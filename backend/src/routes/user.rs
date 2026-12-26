use crate::{
    AppMessage, AppState,
    exchange::ExchangeError,
    middleware::auth::AuthUser,
    types::user::{
        AssetBalance, AssetDepositInput, BalanceResponse, Cliams, DepositResponse, OnRampInput,
        SignInResponse, SignupInputs, SignupResponse,
    },
};
use actix_web::{
    HttpResponse, Responder, get, post,
    web::{self, Json},
};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use futures::channel::oneshot;
use jsonwebtoken::{EncodingKey, Header, encode};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[post("/signup")]
pub async fn sign_up(body: Json<SignupInputs>, app_data: web::Data<AppState>) -> impl Responder {
    let db = &app_data.db;
    let new_id = Uuid::new_v4();

    let password_hash = match Argon2::default().hash_password(body.password.as_bytes()) {
        Ok(hash) => hash.to_string(),
        Err(_) => {
            return HttpResponse::InternalServerError().json(SignupResponse {
                message: String::from("Failed to create user"),
            });
        }
    };

    let query_res = sqlx::query("INSERT INTO users (id, email, password) VALUES ($1, $2, $3)")
        .bind(new_id)
        .bind(&body.email)
        .bind(&password_hash)
        .execute(db)
        .await;

    match query_res {
        Ok(_) => HttpResponse::Ok().json(SignupResponse {
            message: String::from("User created!"),
        }),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            HttpResponse::Conflict().json(SignupResponse {
                message: String::from("User Already Exists"),
            })
        }
        Err(_) => HttpResponse::InternalServerError().json(SignupResponse {
            message: String::from("Failed to create user"),
        }),
    }
}

#[post("/signin")]
pub async fn sign_in(body: Json<SignupInputs>, app_data: web::Data<AppState>) -> impl Responder {
    let query_res = sqlx::query_as::<_, crate::db::User>(
        "SELECT id, email, password FROM users WHERE email = $1 LIMIT 1",
    )
    .bind(&body.email)
    .fetch_optional(&app_data.db)
    .await;

    match query_res {
        Ok(user) => match user {
            Some(u) => {
                let password_valid = PasswordHash::new(&u.password).ok().is_some_and(|parsed| {
                    Argon2::default()
                        .verify_password(body.password.as_bytes(), &parsed)
                        .is_ok()
                });
                if !password_valid {
                    return HttpResponse::Unauthorized().json(SignInResponse {
                        token: None,
                        message: String::from("invalid creds"),
                    });
                }

                let exp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 60 * 60 * 24;
                let claims = Cliams { sub: u.id, exp };
                let token = encode(
                    &Header::default(),
                    &claims,
                    &EncodingKey::from_secret("secret".as_ref()),
                )
                .unwrap();

                return HttpResponse::Ok().json(SignInResponse {
                    token: Some(token),
                    message: String::from("Signin Sucessfull")
                })
                
            }
            None => {
                return HttpResponse::NotFound().json(SignInResponse {
                    token: None,
                    message: String::from("user not found"),
                });
            }
        },
        Err(_) => {
            return HttpResponse::InternalServerError().json(SignInResponse {
                token: None,
                message: String::from("something went wrong"),
            });
        }
    }
}

#[get("/balance")]
pub async fn balance(app_data: web::Data<AppState>, user: AuthUser) -> impl Responder {
    let (tx, rx) = oneshot::channel::<BalanceResponse>();
    if app_data
        .tx
        .unbounded_send(AppMessage::GetBalances(user.0, tx))
        .is_err()
    {
        return HttpResponse::InternalServerError().finish();
    }

    match rx.await {
        Ok(balances) => HttpResponse::Ok().json(balances),
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}

#[post("/onramp")]
pub async fn onramp(
    body: Json<OnRampInput>,
    user: AuthUser,
    app_data: web::Data<AppState>,
) -> impl Responder {
    let (tx, rx) = oneshot::channel::<Result<AssetBalance, ExchangeError>>();
    if app_data
        .tx
        .unbounded_send(AppMessage::OnrampUsd(user.0, body.amount, tx))
        .is_err()
    {
        return HttpResponse::InternalServerError().json(DepositResponse {
            message: String::from("onramp failed."),
        });
    }

    match rx.await {
        Ok(Ok(_)) => HttpResponse::Ok().json(DepositResponse {
            message: String::from("Onramp Successful"),
        }),
        Ok(Err(err)) => HttpResponse::BadRequest().json(DepositResponse {
            message: err.to_string(),
        }),
        Err(_) => HttpResponse::InternalServerError().json(DepositResponse {
            message: String::from("onramp failed."),
        }),
    }
}

#[post("/deposit/{symbol}")]
pub async fn deposit(
    app_state: web::Data<AppState>,
    body: Json<AssetDepositInput>,
    user: AuthUser,
    symbol: web::Path<String>,
) -> impl Responder {
    let (tx, rx) = oneshot::channel::<Result<AssetBalance, ExchangeError>>();
    if app_state
        .tx
        .unbounded_send(AppMessage::DepositStock(
            user.0,
            symbol.into_inner(),
            body.qty,
            tx,
        ))
        .is_err()
    {
        return HttpResponse::InternalServerError().json(DepositResponse {
            message: String::from("depsit failed."),
        });
    }

    match rx.await {
        Ok(Ok(_)) => HttpResponse::Ok().json(DepositResponse {
            message: String::from("Deposit Successful"),
        }),
        Ok(Err(err)) => HttpResponse::BadRequest().json(DepositResponse {
            message: err.to_string(),
        }),
        Err(_) => HttpResponse::InternalServerError().json(DepositResponse {
            message: String::from("depsit failed."),
        }),
    }
}
