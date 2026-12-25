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
use sqlx::{Pool, Postgres};
use std::{
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
    thread::spawn,
};
use types::user::{AssetBalance, BalanceResponse, User};
use uuid::Uuid;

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
    pub tx: Sender<AppMessage>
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
        db: pool,
        tx: spawn_exchange_worker()
    });

    HttpServer::new(move || App::new().app_data(app_data.clone()).configure(configure_routes))
        .bind(("127.0.0.1", 8080))?
        .run()
        .await
}
