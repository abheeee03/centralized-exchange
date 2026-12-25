use serde::{Deserialize, Serialize};
use sqlx::{PgPool, postgres::PgPoolOptions, prelude::FromRow, types::chrono::{self, Utc}};
use uuid::Uuid;

pub async fn init_db() -> PgPool {
    let db_url = std::env::var("DATABASE_URL").expect("PLS SET DB URL");
    
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&db_url)
        .await.expect("failed to connect to database");

    // run migrations    
    sqlx::migrate!("./migrations")
    .run(&pool)
    .await.expect("migration error");

    pool
}

#[derive(Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub password: String
}

#[derive(Serialize, Deserialize, FromRow)]
pub struct Balances {
    pub user_id: Uuid,
    //assets goes here, including usd balance
    pub asset: String,
    //using i64 here since, postgres doesnt support u64
    pub available: i64,
    pub locked: i64
}

#[derive(Serialize, Deserialize, FromRow)]
pub struct Orders {
    pub user_id: Uuid,
    pub order_id: Uuid,
    pub side: String,
    pub symbol: String,
    pub price: i64,
    pub qty: i64,
    pub filled_qty: i64,
    pub status: String,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,   
}