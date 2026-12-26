use std::collections::HashMap;
use std::fmt;

use engine::orderbook::{
    CancelledOrder, CreateOrderReponse, Depth, Match, OpenOrder, Order, OrderType, Orderbook,
};
use uuid::Uuid;

use crate::types::user::{AssetBalance, BalanceResponse};

pub const DEFAULT_SYMBOL: &str = "SOL";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExchangeError {
    InvalidOrder(String),
    InsufficientBalance(String),
    BalanceOverflow(String),
}

impl fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExchangeError::InvalidOrder(msg)
            | ExchangeError::InsufficientBalance(msg)
            | ExchangeError::BalanceOverflow(msg) => write!(f, "{}", msg),
        }
    }
}

pub struct ExchangeState {
    usd_balances: HashMap<Uuid, AssetBalance>,
    stock_balances: HashMap<Uuid, HashMap<String, AssetBalance>>,
    orderbooks: HashMap<String, Orderbook>,
}

impl ExchangeState {
    pub fn new(default_symbol: impl Into<String>) -> Self {
        let symbol = default_symbol.into();
        let mut orderbooks = HashMap::new();
        orderbooks.insert(symbol.clone(), Orderbook::new(symbol));
        Self {
            usd_balances: HashMap::new(),
            stock_balances: HashMap::new(),
            orderbooks,
        }
    }

    pub fn load_balance(&mut self, user_id: Uuid, asset: String, available: u64, locked: u64) {
        let balance = AssetBalance { available, locked };
        if asset == "USD" {
            self.usd_balances.insert(user_id, balance);
        } else {
            self.stock_balances
                .entry(user_id)
                .or_default()
                .insert(asset, balance);
        }
    }

    pub fn onramp_usd(&mut self, user_id: Uuid, amount: u64) -> Result<AssetBalance, ExchangeError> {
        let entry = self.usd_balances.entry(user_id).or_default();
        let next = entry
            .available
            .checked_add(amount)
            .ok_or_else(|| ExchangeError::BalanceOverflow("USD balance overflow".into()))?;
        entry.available = next;
        Ok(*entry)
    }

    pub fn deposit_stock(
        &mut self,
        user_id: Uuid,
        symbol: String,
        qty: u64,
    ) -> Result<AssetBalance, ExchangeError> {
        if symbol.trim().is_empty() {
            return Err(ExchangeError::InvalidOrder(
                "symbol must not be empty".into(),
            ));
        }

        let entry = self
            .stock_balances
            .entry(user_id)
            .or_default()
            .entry(symbol)
            .or_default();
        let next = entry
            .available
            .checked_add(qty)
            .ok_or_else(|| ExchangeError::BalanceOverflow("Stock balance overflow".into()))?;
        entry.available = next;
        Ok(*entry)
    }

    pub fn restore_order(&mut self, symbol: String, side: OrderType, order: Order) {
        let book = self
            .orderbooks
            .entry(symbol.clone())
            .or_insert_with(|| Orderbook::new(symbol));
        book.restore_order(order, side);
    }

    pub fn get_asset_balance(&self, user_id: Uuid, asset: &str) -> AssetBalance {
        if asset == "USD" {
            self.usd_balances.get(&user_id).copied().unwrap_or_default()
        } else {
            self.stock_balances
                .get(&user_id)
                .and_then(|stocks| stocks.get(asset))
                .copied()
                .unwrap_or_default()
        }
    }

    pub fn get_balances(&self, user_id: Uuid) -> BalanceResponse {
        let usd = self.usd_balances.get(&user_id).copied().unwrap_or_default();
        let stocks = self
            .stock_balances
            .get(&user_id)
            .cloned()
            .unwrap_or_default();
        BalanceResponse { usd, stocks }
    }

    pub fn create_order(
        &mut self,
        user_id: Uuid,
        symbol: String,
        side: OrderType,
        price: u32,
        qty: u32,
    ) -> Result<CreateOrderReponse, ExchangeError> {
        if symbol.trim().is_empty() {
            return Err(ExchangeError::InvalidOrder(
                "symbol must not be empty".into(),
            ));
        }
        if price == 0 || qty == 0 {
            return Err(ExchangeError::InvalidOrder(
                "price and qty must be greater than 0".into(),
            ));
        }

        match side {
            OrderType::Bid => {
                let cost = (price as u64) * (qty as u64);
                self.lock_usd(user_id, cost)?;
            }
            OrderType::Ask => {
                self.lock_stock(user_id, &symbol, qty as u64)?;
            }
        }

        let book = self
            .orderbooks
            .entry(symbol.clone())
            .or_insert_with(|| Orderbook::new(symbol.clone()));

        let response = book
            .create_order(
                Order {
                    order_id: Uuid::new_v4(),
                    user_id,
                    price,
                    qty,
                    filled_qty: 0,
                },
                side,
            )
            .map_err(|err| ExchangeError::InvalidOrder(err.to_string()))?;

        for m in &response.matches {
            self.settle_match(side, price, &symbol, m);
        }
        for cancelled in &response.cancelled_orders {
            self.unlock_cancelled(cancelled);
        }

        Ok(response)
    }

    pub fn cancel_order(
        &mut self,
        user_id: Uuid,
        symbol: Option<&str>,
        order_id: Uuid,
    ) -> Option<CancelledOrder> {
        let cancelled = match symbol {
            Some(sym) => self.orderbooks.get_mut(sym)?.cancel(user_id, order_id)?,
            None => self
                .orderbooks
                .values_mut()
                .find_map(|book| book.cancel(user_id, order_id))?,
        };
        self.unlock_cancelled(&cancelled);
        Some(cancelled)
    }

    pub fn depth(&self, symbol: &str) -> Depth {
        self.orderbooks
            .get(symbol)
            .map(Orderbook::depth)
            .unwrap_or_else(|| Depth {
                symbol: symbol.to_string(),
                bids: Vec::new(),
                asks: Vec::new(),
            })
    }

    pub fn open_orders(&self, user_id: Uuid, symbol: Option<&str>) -> Vec<OpenOrder> {
        match symbol {
            Some(sym) => self
                .orderbooks
                .get(sym)
                .map(|book| book.open_orders(user_id))
                .unwrap_or_default(),
            None => self
                .orderbooks
                .values()
                .flat_map(|book| book.open_orders(user_id))
                .collect(),
        }
    }

    fn unlock_cancelled(&mut self, cancelled: &CancelledOrder) {
        let remaining = cancelled.remaining_qty as u64;
        match cancelled.side {
            OrderType::Bid => {
                let refund = (cancelled.price as u64) * remaining;
                self.unlock_usd(cancelled.user_id, refund);
            }
            OrderType::Ask => {
                self.unlock_stock(cancelled.user_id, &cancelled.symbol, remaining);
            }
        }
    }

    fn settle_match(&mut self, taker_side: OrderType, taker_limit_price: u32, symbol: &str, m: &Match) {
        let match_qty = m.qty as u64;
        let exec_value = (m.price as u64) * match_qty;

        let (buyer, seller, reserved_usd) = match taker_side {
            OrderType::Bid => (m.taker, m.maker, (taker_limit_price as u64) * match_qty),
            OrderType::Ask => (m.maker, m.taker, exec_value),
        };

        // Release buyer's locked USD (refunding any price improvement when taker bid > exec price).
        let buyer_usd = self.usd_balances.entry(buyer).or_default();
        buyer_usd.locked -= reserved_usd;
        buyer_usd.available += reserved_usd - exec_value;

        // Credit buyer with purchased stock.
        let buyer_stock = self
            .stock_balances
            .entry(buyer)
            .or_default()
            .entry(symbol.to_string())
            .or_default();
        buyer_stock.available += match_qty;

        // Release seller's locked stock and credit execution USD.
        let seller_stock = self
            .stock_balances
            .entry(seller)
            .or_default()
            .entry(symbol.to_string())
            .or_default();
        seller_stock.locked -= match_qty;

        let seller_usd = self.usd_balances.entry(seller).or_default();
        seller_usd.available += exec_value;
    }

    fn lock_usd(&mut self, user_id: Uuid, amount: u64) -> Result<(), ExchangeError> {
        let bal = self.usd_balances.entry(user_id).or_default();
        if bal.available < amount {
            return Err(ExchangeError::InsufficientBalance(
                "Insufficient USD balance".into(),
            ));
        }
        let next_locked = bal
            .locked
            .checked_add(amount)
            .ok_or_else(|| ExchangeError::BalanceOverflow("USD locked balance overflow".into()))?;
        bal.available -= amount;
        bal.locked = next_locked;
        Ok(())
    }

    fn unlock_usd(&mut self, user_id: Uuid, amount: u64) {
        let bal = self.usd_balances.entry(user_id).or_default();
        bal.locked -= amount;
        bal.available += amount;
    }

    fn lock_stock(&mut self, user_id: Uuid, symbol: &str, qty: u64) -> Result<(), ExchangeError> {
        let bal = self
            .stock_balances
            .entry(user_id)
            .or_default()
            .entry(symbol.to_string())
            .or_default();
        if bal.available < qty {
            return Err(ExchangeError::InsufficientBalance(format!(
                "Insufficient {} balance",
                symbol
            )));
        }
        let next_locked = bal
            .locked
            .checked_add(qty)
            .ok_or_else(|| ExchangeError::BalanceOverflow("Stock locked balance overflow".into()))?;
        bal.available -= qty;
        bal.locked = next_locked;
        Ok(())
    }

    fn unlock_stock(&mut self, user_id: Uuid, symbol: &str, qty: u64) {
        let bal = self
            .stock_balances
            .entry(user_id)
            .or_default()
            .entry(symbol.to_string())
            .or_default();
        bal.locked -= qty;
        bal.available += qty;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bid_rejects_insufficient_usd_and_leaves_book_untouched() {
        let mut ex = ExchangeState::new("SOL");
        let buyer = Uuid::new_v4();
        ex.onramp_usd(buyer, 500).unwrap();

        let err = ex
            .create_order(buyer, "SOL".into(), OrderType::Bid, 100, 6)
            .unwrap_err();
        assert_eq!(
            err,
            ExchangeError::InsufficientBalance("Insufficient USD balance".into())
        );
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 500,
                locked: 0
            }
        );
        assert!(ex.depth("SOL").bids.is_empty());
    }

    #[test]
    fn ask_rejects_insufficient_stock_and_leaves_book_untouched() {
        let mut ex = ExchangeState::new("SOL");
        let seller = Uuid::new_v4();
        ex.deposit_stock(seller, "SOL".into(), 3).unwrap();

        let err = ex
            .create_order(seller, "SOL".into(), OrderType::Ask, 100, 5)
            .unwrap_err();
        assert_eq!(
            err,
            ExchangeError::InsufficientBalance("Insufficient SOL balance".into())
        );
        assert_eq!(
            ex.get_balances(seller).stocks.get("SOL").copied().unwrap(),
            AssetBalance {
                available: 3,
                locked: 0
            }
        );
        assert!(ex.depth("SOL").asks.is_empty());
    }

    #[test]
    fn zero_price_or_qty_is_rejected() {
        let mut ex = ExchangeState::new("SOL");
        let user = Uuid::new_v4();
        ex.onramp_usd(user, 1000).unwrap();

        assert!(matches!(
            ex.create_order(user, "SOL".into(), OrderType::Bid, 0, 5),
            Err(ExchangeError::InvalidOrder(_))
        ));
        assert!(matches!(
            ex.create_order(user, "SOL".into(), OrderType::Bid, 100, 0),
            Err(ExchangeError::InvalidOrder(_))
        ));
        assert!(matches!(
            ex.create_order(user, "  ".into(), OrderType::Bid, 100, 5),
            Err(ExchangeError::InvalidOrder(_))
        ));
    }

    #[test]
    fn resting_orders_lock_and_cancel_unlocks_remainder() {
        let mut ex = ExchangeState::new("SOL");
        let buyer = Uuid::new_v4();
        let seller = Uuid::new_v4();
        ex.onramp_usd(buyer, 1000).unwrap();
        ex.deposit_stock(seller, "SOL".into(), 10).unwrap();

        let bid = ex
            .create_order(buyer, "SOL".into(), OrderType::Bid, 100, 6)
            .unwrap();
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 400,
                locked: 600
            }
        );

        let ask = ex
            .create_order(seller, "SOL".into(), OrderType::Ask, 120, 4)
            .unwrap();
        assert_eq!(
            ex.get_balances(seller).stocks["SOL"],
            AssetBalance {
                available: 6,
                locked: 4
            }
        );

        let cancelled_bid = ex.cancel_order(buyer, None, bid.order_id).unwrap();
        assert_eq!(cancelled_bid.remaining_qty, 6);
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 1000,
                locked: 0
            }
        );

        let cancelled_ask = ex.cancel_order(seller, Some("SOL"), ask.order_id).unwrap();
        assert_eq!(cancelled_ask.remaining_qty, 4);
        assert_eq!(
            ex.get_balances(seller).stocks["SOL"],
            AssetBalance {
                available: 10,
                locked: 0
            }
        );
    }

    #[test]
    fn crossing_bid_settles_with_price_improvement_refund_and_partial_cancel() {
        let mut ex = ExchangeState::new("SOL");
        let seller = Uuid::new_v4();
        let buyer = Uuid::new_v4();

        ex.deposit_stock(seller, "SOL".into(), 4).unwrap();
        ex.onramp_usd(buyer, 2000).unwrap();

        // Seller rests 4 SOL @ 100
        ex.create_order(seller, "SOL".into(), OrderType::Ask, 100, 4)
            .unwrap();

        // Buyer bids 10 SOL @ 110 -> 4 fill @ 100, 6 rest @ 110
        let res = ex
            .create_order(buyer, "SOL".into(), OrderType::Bid, 110, 10)
            .unwrap();
        assert_eq!(res.filled_qty, 4);
        assert_eq!(res.remaining_qty, 6);

        let seller_bal = ex.get_balances(seller);
        assert_eq!(
            seller_bal.usd,
            AssetBalance {
                available: 400,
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

        // Buyer locked 1100; 4*100 spent, 4*(110-100)=40 refunded, 6*110=660 still locked
        let buyer_bal = ex.get_balances(buyer);
        assert_eq!(
            buyer_bal.usd,
            AssetBalance {
                available: 940,
                locked: 660
            }
        );
        assert_eq!(
            buyer_bal.stocks["SOL"],
            AssetBalance {
                available: 4,
                locked: 0
            }
        );

        // Cancel resting remainder -> unlocks 660
        let cancelled = ex.cancel_order(buyer, Some("SOL"), res.order_id).unwrap();
        assert_eq!(cancelled.remaining_qty, 6);
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 1600,
                locked: 0
            }
        );
    }

    #[test]
    fn crossing_ask_settles_against_resting_bid_at_bid_price() {
        let mut ex = ExchangeState::new("SOL");
        let buyer = Uuid::new_v4();
        let seller = Uuid::new_v4();

        ex.onramp_usd(buyer, 1500).unwrap();
        ex.deposit_stock(seller, "SOL".into(), 10).unwrap();

        // Buyer rests 10 SOL @ 120 -> locks 1200 USD
        let bid = ex
            .create_order(buyer, "SOL".into(), OrderType::Bid, 120, 10)
            .unwrap();

        // Seller asks 4 SOL @ 100 -> fills 4 @ 120 (maker's price)
        let ask = ex
            .create_order(seller, "SOL".into(), OrderType::Ask, 100, 4)
            .unwrap();
        assert_eq!(ask.filled_qty, 4);
        assert_eq!(ask.remaining_qty, 0);

        let buyer_bal = ex.get_balances(buyer);
        assert_eq!(
            buyer_bal.usd,
            AssetBalance {
                available: 300,
                locked: 720
            }
        );
        assert_eq!(
            buyer_bal.stocks["SOL"],
            AssetBalance {
                available: 4,
                locked: 0
            }
        );

        let seller_bal = ex.get_balances(seller);
        assert_eq!(
            seller_bal.usd,
            AssetBalance {
                available: 480,
                locked: 0
            }
        );
        assert_eq!(
            seller_bal.stocks["SOL"],
            AssetBalance {
                available: 6,
                locked: 0
            }
        );

        // Cancel remaining 6 of buyer's partially-filled bid -> unlocks 6*120 = 720
        let cancelled = ex.cancel_order(buyer, None, bid.order_id).unwrap();
        assert_eq!(cancelled.remaining_qty, 6);
        assert_eq!(
            ex.get_balances(buyer).usd,
            AssetBalance {
                available: 1020,
                locked: 0
            }
        );
    }

    #[test]
    fn self_trade_stp_unlocks_cancelled_maker_balance() {
        let mut ex = ExchangeState::new("SOL");
        let user = Uuid::new_v4();
        ex.onramp_usd(user, 1000).unwrap();
        ex.deposit_stock(user, "SOL".into(), 5).unwrap();

        // Rest ask: locks 5 SOL
        ex.create_order(user, "SOL".into(), OrderType::Ask, 100, 5)
            .unwrap();
        assert_eq!(
            ex.get_balances(user).stocks["SOL"],
            AssetBalance {
                available: 0,
                locked: 5
            }
        );

        // Self-crossing bid cancels stale ask (unlocking 5 SOL) and rests bid (locking 500 USD)
        let res = ex
            .create_order(user, "SOL".into(), OrderType::Bid, 100, 5)
            .unwrap();
        assert_eq!(res.cancelled_orders.len(), 1);
        assert_eq!(
            ex.get_balances(user).stocks["SOL"],
            AssetBalance {
                available: 5,
                locked: 0
            }
        );
        assert_eq!(
            ex.get_balances(user).usd,
            AssetBalance {
                available: 500,
                locked: 500
            }
        );
    }

    #[test]
    fn multiple_markets_stay_isolated() {
        let mut ex = ExchangeState::new("SOL");
        let trader = Uuid::new_v4();
        let counterparty = Uuid::new_v4();

        ex.onramp_usd(trader, 5000).unwrap();
        ex.deposit_stock(counterparty, "BTC".into(), 2).unwrap();
        ex.deposit_stock(counterparty, "SOL".into(), 10).unwrap();

        ex.create_order(counterparty, "BTC".into(), OrderType::Ask, 1000, 2)
            .unwrap();
        ex.create_order(counterparty, "SOL".into(), OrderType::Ask, 100, 5)
            .unwrap();

        let btc_bid = ex
            .create_order(trader, "BTC".into(), OrderType::Bid, 1000, 1)
            .unwrap();
        assert_eq!(btc_bid.filled_qty, 1);

        assert_eq!(ex.depth("BTC").asks[0].qty, 1);
        assert_eq!(ex.depth("SOL").asks[0].qty, 5);
        assert_eq!(ex.open_orders(counterparty, None).len(), 2);
        assert_eq!(ex.open_orders(counterparty, Some("BTC")).len(), 1);
    }
}
