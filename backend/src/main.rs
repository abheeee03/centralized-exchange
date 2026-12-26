use actix_web::{
    App, HttpServer,
    web::{self},
};
use engine::orderbook::{CancelledOrder, CreateOrderReponse, Depth, OpenOrder, Order, OrderType};
use exchange::{DEFAULT_SYMBOL, ExchangeError, ExchangeState};
use routes::{
    order,
    user::{balance, deposit, onramp, sign_in, sign_up},
};
use sqlx::{Pool, Postgres};
use std::collections::HashSet;
use types::user::{AssetBalance, BalanceResponse};
use uuid::Uuid;
use futures::{
    StreamExt,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
};
use crate::db::init_db;

pub mod exchange;
pub mod middleware;
pub mod routes;
pub mod types;
pub mod db;
pub enum AppMessage {
    OnrampUsd(Uuid, u64, oneshot::Sender<Result<AssetBalance, ExchangeError>>),
    DepositStock(
        Uuid,
        String,
        u64,
        oneshot::Sender<Result<AssetBalance, ExchangeError>>,
    ),
    GetBalances(Uuid, oneshot::Sender<BalanceResponse>),
    CreateOrder(
        Uuid,
        String,
        OrderType,
        u32,
        u32,
        oneshot::Sender<Result<CreateOrderReponse, ExchangeError>>,
    ),
    CancelOrder(
        Uuid,
        Option<String>,
        Uuid,
        oneshot::Sender<Option<CancelledOrder>>,
    ),
    GetDepth(String, oneshot::Sender<Depth>),
    GetOpenOrders(Uuid, Option<String>, oneshot::Sender<Vec<OpenOrder>>),
}

pub struct AppState {
    pub db: Pool<Postgres>,
    pub tx: UnboundedSender<AppMessage>
}

async fn credit_balance_db(
    db: &Pool<Postgres>,
    user_id: Uuid,
    asset: &str,
    amount: u64,
) -> Result<(), ExchangeError> {
    let amount_i64 = i64::try_from(amount)
        .map_err(|_| ExchangeError::BalanceOverflow("Balance amount exceeds i64 range".into()))?;

    sqlx::query(
        "INSERT INTO balances (user_id, asset, available, locked)
         VALUES ($1, $2, $3, 0)
         ON CONFLICT (user_id, asset)
         DO UPDATE SET available = balances.available + EXCLUDED.available",
    )
    .bind(user_id)
    .bind(asset)
    .bind(amount_i64)
    .execute(db)
    .await
    .map_err(|err| ExchangeError::InvalidOrder(format!("Database error: {}", err)))?;

    Ok(())
}

async fn hydrate_balances(db: &Pool<Postgres>, state: &mut ExchangeState) {
    let rows = sqlx::query_as::<_, db::Balances>(
        "SELECT user_id, asset, available, locked FROM balances",
    )
    .fetch_all(db)
    .await
    .expect("failed to load balances from database");

    for row in rows {
        let available = u64::try_from(row.available).expect("negative available balance in db");
        let locked = u64::try_from(row.locked).expect("negative locked balance in db");
        state.load_balance(row.user_id, row.asset, available, locked);
    }
}

async fn hydrate_orders(db: &Pool<Postgres>, state: &mut ExchangeState) {
    let rows = sqlx::query_as::<_, db::Orders>(
        "SELECT user_id, order_id, side, symbol, price, qty, filled_qty, status, created_at, updated_at
         FROM orders
         WHERE status IN ('open', 'partially_filled')
         ORDER BY created_at ASC",
    )
    .fetch_all(db)
    .await
    .expect("failed to load resting orders from database");

    for row in rows {
        let side = match row.side.as_str() {
            "Bid" => OrderType::Bid,
            "Ask" => OrderType::Ask,
            other => panic!("unexpected order side in db: {}", other),
        };
        let price = u32::try_from(row.price).expect("order price out of u32 range");
        let qty = u32::try_from(row.qty).expect("order qty out of u32 range");
        let filled_qty = u32::try_from(row.filled_qty).expect("order filled_qty out of u32 range");

        state.restore_order(
            row.symbol,
            side,
            Order {
                order_id: row.order_id,
                user_id: row.user_id,
                price,
                qty,
                filled_qty,
            },
        );
    }
}

async fn upsert_balance_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    user_id: Uuid,
    asset: &str,
    bal: AssetBalance,
) -> Result<(), sqlx::Error> {
    let available = i64::try_from(bal.available)
        .map_err(|_| sqlx::Error::Protocol("available balance exceeds i64".into()))?;
    let locked = i64::try_from(bal.locked)
        .map_err(|_| sqlx::Error::Protocol("locked balance exceeds i64".into()))?;

    sqlx::query(
        "INSERT INTO balances (user_id, asset, available, locked)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (user_id, asset)
         DO UPDATE SET available = EXCLUDED.available, locked = EXCLUDED.locked",
    )
    .bind(user_id)
    .bind(asset)
    .bind(available)
    .bind(locked)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

fn side_to_str(side: OrderType) -> &'static str {
    match side {
        OrderType::Bid => "Bid",
        OrderType::Ask => "Ask",
    }
}

fn order_status(filled_qty: u32, remaining_qty: u32) -> &'static str {
    if remaining_qty == 0 {
        "filled"
    } else if filled_qty > 0 {
        "partially_filled"
    } else {
        "open"
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_create_order(
    db: &Pool<Postgres>,
    state: &ExchangeState,
    user_id: Uuid,
    symbol: &str,
    side: OrderType,
    price: u32,
    qty: u32,
    res: &CreateOrderReponse,
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;

    let status = order_status(res.filled_qty, res.remaining_qty);
    sqlx::query(
        "INSERT INTO orders (order_id, user_id, symbol, side, price, qty, filled_qty, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(res.order_id)
    .bind(user_id)
    .bind(symbol)
    .bind(side_to_str(side))
    .bind(price as i64)
    .bind(qty as i64)
    .bind(res.filled_qty as i64)
    .bind(status)
    .execute(&mut *tx)
    .await?;

    let mut affected_balances: HashSet<(Uuid, String)> = HashSet::new();
    affected_balances.insert((user_id, "USD".to_string()));
    affected_balances.insert((user_id, symbol.to_string()));

    for m in &res.matches {
        sqlx::query(
            "UPDATE orders
             SET filled_qty = filled_qty + $1,
                 status = CASE WHEN filled_qty + $1 >= qty THEN 'filled' ELSE 'partially_filled' END,
                 updated_at = now()
             WHERE order_id = $2",
        )
        .bind(m.qty as i64)
        .bind(m.maker_order_id)
        .execute(&mut *tx)
        .await?;

        affected_balances.insert((m.maker, "USD".to_string()));
        affected_balances.insert((m.maker, symbol.to_string()));
    }

    for cancelled in &res.cancelled_orders {
        sqlx::query(
            "UPDATE orders SET status = 'cancelled', updated_at = now() WHERE order_id = $1",
        )
        .bind(cancelled.order_id)
        .execute(&mut *tx)
        .await?;

        let asset = match cancelled.side {
            OrderType::Bid => "USD".to_string(),
            OrderType::Ask => cancelled.symbol.clone(),
        };
        affected_balances.insert((cancelled.user_id, asset));
    }

    for (uid, asset) in affected_balances {
        let bal = state.get_asset_balance(uid, &asset);
        upsert_balance_tx(&mut tx, uid, &asset, bal).await?;
    }

    tx.commit().await?;
    Ok(())
}

async fn persist_cancel_order(
    db: &Pool<Postgres>,
    state: &ExchangeState,
    cancelled: &CancelledOrder,
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;

    sqlx::query(
        "UPDATE orders
         SET status = 'cancelled', updated_at = now()
         WHERE order_id = $1 AND user_id = $2",
    )
    .bind(cancelled.order_id)
    .bind(cancelled.user_id)
    .execute(&mut *tx)
    .await?;

    let asset = match cancelled.side {
        OrderType::Bid => "USD",
        OrderType::Ask => &cancelled.symbol,
    };
    let bal = state.get_asset_balance(cancelled.user_id, asset);
    upsert_balance_tx(&mut tx, cancelled.user_id, asset, bal).await?;

    tx.commit().await?;
    Ok(())
}

pub async fn spawn_exchange_worker(db: Pool<Postgres>) -> UnboundedSender<AppMessage> {
    let mut state = ExchangeState::new(DEFAULT_SYMBOL);
    hydrate_balances(&db, &mut state).await;
    hydrate_orders(&db, &mut state).await;

    let (tx, mut rx) = mpsc::unbounded();

    actix_web::rt::spawn(async move {
        while let Some(message) = rx.next().await {
            match message {
                AppMessage::OnrampUsd(user_id, amount, tx) => {
                    let res = match credit_balance_db(&db, user_id, "USD", amount).await {
                        Ok(()) => state.onramp_usd(user_id, amount),
                        Err(err) => Err(err),
                    };
                    let _ = tx.send(res);
                }
                AppMessage::DepositStock(user_id, symbol, qty, tx) => {
                    if symbol.trim().is_empty() {
                        let _ = tx.send(Err(ExchangeError::InvalidOrder(
                            "symbol must not be empty".into(),
                        )));
                        continue;
                    }
                    let res = match credit_balance_db(&db, user_id, &symbol, qty).await {
                        Ok(()) => state.deposit_stock(user_id, symbol, qty),
                        Err(err) => Err(err),
                    };
                    let _ = tx.send(res);
                }
                AppMessage::GetBalances(user_id, tx) => {
                    let _ = tx.send(state.get_balances(user_id));
                }
                AppMessage::CreateOrder(user_id, symbol, order_type, price, qty, tx) => {
                    let res = state.create_order(user_id, symbol.clone(), order_type, price, qty);
                    if let Ok(ref created) = res {
                        if let Err(err) = persist_create_order(
                            &db, &state, user_id, &symbol, order_type, price, qty, created,
                        )
                        .await
                        {
                            eprintln!("failed to persist create_order {}: {}", created.order_id, err);
                            let _ = tx.send(Err(ExchangeError::InvalidOrder(format!(
                                "Database error: {}",
                                err
                            ))));
                            continue;
                        }
                    }
                    let _ = tx.send(res);
                }
                AppMessage::CancelOrder(user_id, symbol, order_id, tx) => {
                    let cancelled = state.cancel_order(user_id, symbol.as_deref(), order_id);
                    if let Some(ref c) = cancelled {
                        if let Err(err) = persist_cancel_order(&db, &state, c).await {
                            eprintln!("failed to persist cancel_order {}: {}", c.order_id, err);
                        }
                    }
                    let _ = tx.send(cancelled);
                }
                AppMessage::GetDepth(symbol, tx) => {
                    let _ = tx.send(state.depth(&symbol));
                }
                AppMessage::GetOpenOrders(user_id, symbol, tx) => {
                    let _ = tx.send(state.open_orders(user_id, symbol.as_deref()));
                }
            }
        }
    });

    tx
}


pub fn configure_routes(cfg: &mut web::ServiceConfig) {
    cfg.service(sign_up)
        .service(sign_in)
        .service(balance)
        .service(onramp)
        .service(deposit)
        .service(order::create_order)
        .service(order::cancel_order)
        .service(order::depth)
        .service(order::depth_by_symbol)
        .service(order::open_orders)
        .service(order::open_orders_by_symbol);
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let _ = dotenvy::dotenv();
    let pool = init_db().await;
    let app_data = web::Data::new(AppState {
        tx: spawn_exchange_worker(pool.clone()).await,
        db: pool,
    });

    HttpServer::new(move || App::new().app_data(app_data.clone()).configure(configure_routes))
        .bind(("127.0.0.1", 8080))?
        .run()
        .await
}
