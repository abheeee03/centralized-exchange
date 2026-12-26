use actix_web::{
    HttpResponse, Responder, get, post,
    web::{self, Json},
};
use engine::orderbook::{CancelledOrder, CreateOrderReponse, Depth, OpenOrder, OrderType};
use futures::channel::oneshot;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    AppMessage, AppState,
    exchange::{DEFAULT_SYMBOL, ExchangeError},
    middleware::auth::AuthUser,
};

fn default_symbol() -> String {
    DEFAULT_SYMBOL.to_string()
}

#[derive(Serialize, Deserialize)]
struct CreateOrderBody {
    #[serde(default = "default_symbol")]
    pub symbol: String,
    pub side: OrderType,
    pub price: u32,
    pub qty: u32,
}

#[derive(Serialize, Deserialize)]
struct CreateOrderHttpResponse {
    pub data: CreateOrderReponse,
}

#[post("/order")]
pub async fn create_order(
    body: Json<CreateOrderBody>,
    app_data: web::Data<AppState>,
    user: AuthUser,
) -> impl Responder {
    let body = body.into_inner();
    let (tx, rx) = oneshot::channel::<Result<CreateOrderReponse, ExchangeError>>();
    if app_data
        .tx
        .unbounded_send(AppMessage::CreateOrder(
            user.0,
            body.symbol,
            body.side,
            body.price,
            body.qty,
            tx,
        ))
        .is_err()
    {
        return HttpResponse::InternalServerError().finish();
    }

    match rx.await {
        Ok(Ok(res)) => HttpResponse::Ok().json(CreateOrderHttpResponse { data: res }),
        Ok(Err(err)) => HttpResponse::BadRequest().json(serde_json::json!({
            "message": err.to_string()
        })),
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}

#[derive(Deserialize)]
struct CancelOrderBody {
    pub order_id: Uuid,
    pub symbol: Option<String>,
}

#[derive(Serialize)]
struct CancelOrderHttpResponse {
    pub data: CancelledOrder,
}

#[post("/order/cancel")]
pub async fn cancel_order(
    body: Json<CancelOrderBody>,
    app_data: web::Data<AppState>,
    user: AuthUser,
) -> impl Responder {
    let body = body.into_inner();
    let (tx, rx) = oneshot::channel::<Option<CancelledOrder>>();
    if app_data
        .tx
        .unbounded_send(AppMessage::CancelOrder(
            user.0,
            body.symbol,
            body.order_id,
            tx,
        ))
        .is_err()
    {
        return HttpResponse::InternalServerError().finish();
    }

    match rx.await {
        Ok(Some(order)) => HttpResponse::Ok().json(CancelOrderHttpResponse { data: order }),
        Ok(None) => HttpResponse::NotFound().json(serde_json::json!({
            "message": "Order not found"
        })),
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}

#[derive(Deserialize)]
pub struct SymbolQuery {
    pub symbol: Option<String>,
}

async fn fetch_depth(app_data: &web::Data<AppState>, symbol: String) -> HttpResponse {
    let (tx, rx) = oneshot::channel::<Depth>();
    if app_data.tx.unbounded_send(AppMessage::GetDepth(symbol, tx)).is_err() {
        return HttpResponse::InternalServerError().finish();
    }
    match rx.await {
        Ok(book) => HttpResponse::Ok().json(book),
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}

#[get("/depth")]
pub async fn depth(
    app_data: web::Data<AppState>,
    query: web::Query<SymbolQuery>,
    _user: AuthUser,
) -> impl Responder {
    let symbol = query
        .into_inner()
        .symbol
        .unwrap_or_else(default_symbol);
    fetch_depth(&app_data, symbol).await
}

#[get("/depth/{symbol}")]
pub async fn depth_by_symbol(
    app_data: web::Data<AppState>,
    symbol: web::Path<String>,
    _user: AuthUser,
) -> impl Responder {
    fetch_depth(&app_data, symbol.into_inner()).await
}

async fn fetch_open_orders(
    app_data: &web::Data<AppState>,
    user_id: Uuid,
    symbol: Option<String>,
) -> HttpResponse {
    let (tx, rx) = oneshot::channel::<Vec<OpenOrder>>();
    if app_data
        .tx
        .unbounded_send(AppMessage::GetOpenOrders(user_id, symbol, tx))
        .is_err()
    {
        return HttpResponse::InternalServerError().finish();
    }
    match rx.await {
        Ok(orders) => HttpResponse::Ok().json(orders),
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}

#[get("/orders")]
pub async fn open_orders(
    app_data: web::Data<AppState>,
    query: web::Query<SymbolQuery>,
    user: AuthUser,
) -> impl Responder {
    fetch_open_orders(&app_data, user.0, query.into_inner().symbol).await
}

#[get("/orders/{symbol}")]
pub async fn open_orders_by_symbol(
    app_data: web::Data<AppState>,
    symbol: web::Path<String>,
    user: AuthUser,
) -> impl Responder {
    fetch_open_orders(&app_data, user.0, Some(symbol.into_inner())).await
}
