use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
pub struct SignupInputs {
    pub email: String,
    pub password: String
}

#[derive(Serialize, Deserialize)]
pub struct SignupResponse {
    pub message: String
}

#[derive(Serialize, Deserialize)]
pub struct SignInResponse {
    pub message: String,
    pub token: Option<String>
}

pub struct User {
    pub id: Uuid,
    pub email: String,
    pub password: String
}

#[derive(Serialize, Deserialize)]
pub struct Cliams {
    pub sub: Uuid,
    pub exp: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AssetBalance {
    pub available: u64,
    pub locked: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct BalanceResponse {
    pub usd: AssetBalance,
    pub stocks: HashMap<String, AssetBalance>,
}

#[derive(Serialize, Deserialize)]
pub struct OnRampInput {
    pub amount: u64
}

#[derive(Serialize, Deserialize)]
pub struct AuthErrorRepsonse {
    pub message: String
}

#[derive(Serialize, Deserialize)]
pub struct AssetDepositInput {
    pub qty: u64
}

#[derive(Serialize, Deserialize)]
pub struct DepositResponse {
    pub message: String
}
