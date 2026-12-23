use actix_web::{
    App, HttpServer,
    web::{self},
};
use engine::orderbook::{CancelledOrder, CreateOrderReponse, Depth, OpenOrder, OrderType};
use exchange::{DEFAULT_SYMBOL, ExchangeError, ExchangeState};
use futures::channel::oneshot;
use routes::{
    order,
    user::{balance, deposit, onramp, sign_in, sign_up},
};
use std::{
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
    thread::spawn,
};
use types::user::{AssetBalance, BalanceResponse, User};
use uuid::Uuid;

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
    pub users: Mutex<Vec<User>>,
    pub tx: Sender<AppMessage>,
}

pub fn spawn_exchange_worker() -> Sender<AppMessage> {
    let (tx, rx) = mpsc::channel();

    spawn(move || {
        let mut state = ExchangeState::new(DEFAULT_SYMBOL);

        while let Ok(message) = rx.recv() {
            match message {
                AppMessage::OnrampUsd(user_id, amount, tx) => {
                    let _ = tx.send(state.onramp_usd(user_id, amount));
                }
                AppMessage::DepositStock(user_id, symbol, qty, tx) => {
                    let _ = tx.send(state.deposit_stock(user_id, symbol, qty));
                }
                AppMessage::GetBalances(user_id, tx) => {
                    let _ = tx.send(state.get_balances(user_id));
                }
                AppMessage::CreateOrder(user_id, symbol, order_type, price, qty, tx) => {
                    let _ = tx.send(state.create_order(user_id, symbol, order_type, price, qty));
                }
                AppMessage::CancelOrder(user_id, symbol, order_id, tx) => {
                    let _ = tx.send(state.cancel_order(user_id, symbol.as_deref(), order_id));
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

pub fn new_app_state() -> web::Data<AppState> {
    web::Data::new(AppState {
        users: Mutex::new(vec![]),
        tx: spawn_exchange_worker(),
    })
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
    let app_data = new_app_state();

    HttpServer::new(move || App::new().app_data(app_data.clone()).configure(configure_routes))
        .bind(("127.0.0.1", 8080))?
        .run()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{http::StatusCode, test};
    use serde_json::json;
    use types::user::{AssetBalance, BalanceResponse, SignInResponse};

    macro_rules! sign_up_and_in {
        ($app:expr, $email:expr) => {{
            let req = test::TestRequest::post()
                .uri("/signup")
                .set_json(json!({ "email": $email, "password": "pw" }))
                .to_request();
            let resp = test::call_service(&$app, req).await;
            assert_eq!(resp.status(), StatusCode::OK);

            let req = test::TestRequest::post()
                .uri("/signin")
                .set_json(json!({ "email": $email, "password": "pw" }))
                .to_request();
            let body: SignInResponse = test::call_and_read_body_json(&$app, req).await;
            body.token.expect("expected JWT token")
        }};
    }

    #[actix_web::test]
    async fn end_to_end_order_locking_settlement_and_cancel() {
        let app_data = new_app_state();
        let app = test::init_service(
            App::new()
                .app_data(app_data)
                .configure(configure_routes),
        )
        .await;

        let seller_token = sign_up_and_in!(app, "seller@example.com");
        let buyer_token = sign_up_and_in!(app, "buyer@example.com");

        // Seller deposits 5 SOL
        let req = test::TestRequest::post()
            .uri("/deposit/SOL")
            .insert_header(("Authorization", format!("Bearer {}", seller_token)))
            .set_json(json!({ "qty": 5 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        // Buyer onramps 1000 USD
        let req = test::TestRequest::post()
            .uri("/onramp")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .set_json(json!({ "amount": 1000 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        // Seller places Ask: 5 SOL @ 100
        let req = test::TestRequest::post()
            .uri("/order")
            .insert_header(("Authorization", format!("Bearer {}", seller_token)))
            .set_json(json!({ "side": "Ask", "price": 100, "qty": 5 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        // Seller's 5 SOL is now locked
        let req = test::TestRequest::get()
            .uri("/balance")
            .insert_header(("Authorization", format!("Bearer {}", seller_token)))
            .to_request();
        let seller_bal: BalanceResponse = test::call_and_read_body_json(&app, req).await;
        assert_eq!(
            seller_bal.stocks["SOL"],
            AssetBalance {
                available: 0,
                locked: 5
            }
        );

        // Buyer cannot place a Bid exceeding available USD (110 * 10 = 1100 > 1000)
        let req = test::TestRequest::post()
            .uri("/order")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .set_json(json!({ "side": "Bid", "price": 110, "qty": 10 }))
            .to_request();
        assert_eq!(
            test::call_service(&app, req).await.status(),
            StatusCode::BAD_REQUEST
        );

        // Buyer places Bid: 8 SOL @ 110 (5 fill @ 100, 3 rest @ 110)
        let req = test::TestRequest::post()
            .uri("/order")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .set_json(json!({ "side": "Bid", "price": 110, "qty": 8 }))
            .to_request();
        let order_resp: serde_json::Value = test::call_and_read_body_json(&app, req).await;
        assert_eq!(order_resp["data"]["filled_qty"], 5);
        assert_eq!(order_resp["data"]["remaining_qty"], 3);
        let order_id = order_resp["data"]["order_id"].as_str().unwrap().to_string();

        // Check buyer balance: 1000 - 5*100 - 3*110 = 170 available, 330 locked, 5 SOL available
        let req = test::TestRequest::get()
            .uri("/balance")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .to_request();
        let buyer_bal: BalanceResponse = test::call_and_read_body_json(&app, req).await;
        assert_eq!(
            buyer_bal.usd,
            AssetBalance {
                available: 170,
                locked: 330
            }
        );
        assert_eq!(
            buyer_bal.stocks["SOL"],
            AssetBalance {
                available: 5,
                locked: 0
            }
        );

        // Check seller balance: 500 USD available, 0 SOL
        let req = test::TestRequest::get()
            .uri("/balance")
            .insert_header(("Authorization", format!("Bearer {}", seller_token)))
            .to_request();
        let seller_bal: BalanceResponse = test::call_and_read_body_json(&app, req).await;
        assert_eq!(
            seller_bal.usd,
            AssetBalance {
                available: 500,
                locked: 0
            }
        );
        assert_eq!(
            seller_bal.stocks["SOL"],
            AssetBalance {
                available: 0,
                locked: 0
            }
        );

        // Cancel remaining 3 SOL @ 110 -> unlocks 330 USD back to 500 available
        let req = test::TestRequest::post()
            .uri("/order/cancel")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .set_json(json!({ "order_id": order_id }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        let req = test::TestRequest::get()
            .uri("/balance")
            .insert_header(("Authorization", format!("Bearer {}", buyer_token)))
            .to_request();
        let buyer_bal: BalanceResponse = test::call_and_read_body_json(&app, req).await;
        assert_eq!(
            buyer_bal.usd,
            AssetBalance {
                available: 500,
                locked: 0
            }
        );
    }

    #[actix_web::test]
    async fn large_price_times_qty_does_not_overflow_u32() {
        let mut ex = ExchangeState::new("SOL");
        let buyer = Uuid::new_v4();
        ex.onramp_usd(buyer, 10_000_000_000).unwrap();
        let res = ex
            .create_order(buyer, "SOL".into(), OrderType::Bid, 100_000, 100_000)
            .unwrap();
        assert_eq!(res.remaining_qty, 100_000);
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 0,
                locked: 10_000_000_000
            }
        );
    }

    #[actix_web::test]
    async fn multi_market_orders_depth_and_open_orders_via_http() {
        let app_data = new_app_state();
        let app = test::init_service(
            App::new()
                .app_data(app_data)
                .configure(configure_routes),
        )
        .await;

        let token = sign_up_and_in!(app, "multi@example.com");

        let req = test::TestRequest::post()
            .uri("/deposit/BTC")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({ "qty": 3 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        let req = test::TestRequest::post()
            .uri("/onramp")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({ "amount": 500 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        // Place BTC Ask and SOL Bid
        let req = test::TestRequest::post()
            .uri("/order")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({ "symbol": "BTC", "side": "Ask", "price": 50000, "qty": 2 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        let req = test::TestRequest::post()
            .uri("/order")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({ "side": "Bid", "price": 100, "qty": 4 }))
            .to_request();
        assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);

        // Check /depth/BTC vs default /depth (SOL)
        let req = test::TestRequest::get()
            .uri("/depth/BTC")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let btc_depth: Depth = test::call_and_read_body_json(&app, req).await;
        assert_eq!(btc_depth.symbol, "BTC");
        assert_eq!(btc_depth.asks.len(), 1);
        assert_eq!(btc_depth.asks[0].qty, 2);

        let req = test::TestRequest::get()
            .uri("/depth")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let sol_depth: Depth = test::call_and_read_body_json(&app, req).await;
        assert_eq!(sol_depth.symbol, "SOL");
        assert_eq!(sol_depth.bids.len(), 1);
        assert_eq!(sol_depth.bids[0].qty, 4);

        // /orders returns both markets; /orders/BTC returns only BTC
        let req = test::TestRequest::get()
            .uri("/orders")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let all_orders: Vec<OpenOrder> = test::call_and_read_body_json(&app, req).await;
        assert_eq!(all_orders.len(), 2);

        let req = test::TestRequest::get()
            .uri("/orders/BTC")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let btc_orders: Vec<OpenOrder> = test::call_and_read_body_json(&app, req).await;
        assert_eq!(btc_orders.len(), 1);
        assert_eq!(btc_orders[0].symbol, "BTC");
    }
}
