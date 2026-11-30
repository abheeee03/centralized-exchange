use crate::{
    AppMessage, AppState,
    exchange::ExchangeError,
    middleware::auth::AuthUser,
    types::user::{
        AssetBalance, AssetDepositInput, BalanceResponse, Cliams, DepositResponse, OnRampInput,
        SignInResponse, SignupInputs, SignupResponse, User,
    },
};
use actix_web::{
    HttpResponse, Responder, get, post,
    web::{self, Json},
};
use futures::channel::oneshot;
use jsonwebtoken::{EncodingKey, Header, encode};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[post("/signup")]
pub async fn sign_up(body: Json<SignupInputs>, app_data: web::Data<AppState>) -> impl Responder {
    let mut users_data = app_data.users.lock().unwrap();
    let found_user = users_data.iter().find(|u| u.email == body.email);
    if found_user.is_none() {
        let new_id = Uuid::new_v4();
        users_data.push(User {
            id: new_id,
            email: body.email.clone(),
            // should ideally be hased
            password: body.password.clone(),
        });
        HttpResponse::Ok().json(SignupResponse {
            message: String::from("User created!"),
        })
    } else {
        HttpResponse::Conflict().json(SignupResponse {
            message: String::from("User Already Exists"),
        })
    }
}

#[post("/signin")]
pub async fn sign_in(body: Json<SignupInputs>, app_data: web::Data<AppState>) -> impl Responder {
    let data = app_data.users.lock().unwrap();

    let Some(user) = data.iter().find(|u| u.email == body.email) else {
        return HttpResponse::NotFound().json(SignInResponse {
            token: Option::None,
            message: String::from("User not found"),
        });
    };

    if user.password == body.password {
        let exp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 60 * 60 * 24;
        let claims = Cliams { sub: user.id, exp };
        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret("secret".as_ref()),
        )
        .unwrap();
        return HttpResponse::Ok().json(SignInResponse {
            message: String::from("Ok"),
            token: Some(token),
        });
    } else {
        return HttpResponse::Unauthorized().json(SignInResponse {
            message: String::from("Invalid Creds"),
            token: Option::None,
        });
    }
}

#[get("/balance")]
pub async fn balance(app_data: web::Data<AppState>, user: AuthUser) -> impl Responder {
    let (tx, rx) = oneshot::channel::<BalanceResponse>();
    if app_data
        .tx
        .send(AppMessage::GetBalances(user.0, tx))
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
        .send(AppMessage::OnrampUsd(user.0, body.amount, tx))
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
        .send(AppMessage::DepositStock(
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
