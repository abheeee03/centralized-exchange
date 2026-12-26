use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Debug, Copy, Clone, PartialEq, Eq)]
pub enum OrderType {
    Bid,
    Ask,
}

impl OrderType {
    pub fn opposite(self) -> Self {
        match self {
            OrderType::Bid => OrderType::Ask,
            OrderType::Ask => OrderType::Bid,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderbookError {
    InvalidOrder(&'static str),
}

impl fmt::Display for OrderbookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrderbookError::InvalidOrder(msg) => write!(f, "{}", msg),
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Match {
    pub taker: Uuid,
    pub maker: Uuid,
    pub maker_order_id: Uuid,
    pub price: u32,
    pub qty: u32,
}

pub struct PriceLevel {
    pub total_qty: u32,
    pub orders: VecDeque<Order>,
}

#[derive(Serialize, Deserialize, Debug, Copy, Clone)]
pub struct Order {
    pub order_id: Uuid,
    pub user_id: Uuid,
    pub price: u32,
    pub qty: u32,
    pub filled_qty: u32,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct CreateOrderReponse {
    pub order_id: Uuid,
    pub matches: Vec<Match>,
    pub filled_qty: u32,
    pub remaining_qty: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancelled_orders: Vec<CancelledOrder>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CancelledOrder {
    pub order_id: Uuid,
    pub user_id: Uuid,
    pub symbol: String,
    pub side: OrderType,
    pub price: u32,
    pub remaining_qty: u32,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct DepthLevel {
    pub price: u32,
    pub qty: u32,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Depth {
    pub symbol: String,
    pub bids: Vec<DepthLevel>,
    pub asks: Vec<DepthLevel>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct OpenOrder {
    pub order_id: Uuid,
    pub user_id: Uuid,
    pub symbol: String,
    pub side: OrderType,
    pub price: u32,
    pub qty: u32,
    pub filled_qty: u32,
}

#[derive(Copy, Clone)]
struct OrderLoc {
    side: OrderType,
    price: u32,
}

pub struct Orderbook {
    pub symbol: String,
    pub asks: BTreeMap<u32, PriceLevel>,
    pub bids: BTreeMap<u32, PriceLevel>,
    index: HashMap<Uuid, OrderLoc>,
}

impl Orderbook {
    pub fn new(symbol: String) -> Self {
        Self {
            symbol,
            asks: BTreeMap::new(),
            bids: BTreeMap::new(),
            index: HashMap::new(),
        }
    }

    pub fn create_order(
        &mut self,
        order: Order,
        order_type: OrderType,
    ) -> Result<CreateOrderReponse, OrderbookError> {
        if order.price == 0 || order.qty == 0 {
            return Err(OrderbookError::InvalidOrder(
                "price and qty must be greater than 0",
            ));
        }

        let mut remaining = order.qty;
        let mut matches: Vec<Match> = Vec::new();
        let mut cancelled_orders: Vec<CancelledOrder> = Vec::new();
        let maker_side = order_type.opposite();
        let symbol = self.symbol.clone();

        while remaining > 0 {
            let Some(best_price) = self.next_crossing_price(order_type, order.price) else {
                break;
            };

            let (remove_level, removed_ids) = {
                let level = self.levels_mut(maker_side).get_mut(&best_price).unwrap();
                let mut removed_ids = Vec::new();

                while remaining > 0 && !level.orders.is_empty() {
                    if level.orders.front().unwrap().user_id == order.user_id {
                        // Cancel-oldest STP: evict the resting self-order so it neither self-trades
                        // nor blocks other users' orders behind it or leaves a crossed book.
                        let stale = level.orders.pop_front().unwrap();
                        let stale_remaining = stale.qty - stale.filled_qty;
                        level.total_qty -= stale_remaining;
                        removed_ids.push(stale.order_id);
                        cancelled_orders.push(CancelledOrder {
                            order_id: stale.order_id,
                            user_id: stale.user_id,
                            symbol: symbol.clone(),
                            side: maker_side,
                            price: stale.price,
                            remaining_qty: stale_remaining,
                        });
                        continue;
                    }

                    let maker_order = level.orders.front_mut().unwrap();
                    let resting_qty = maker_order.qty - maker_order.filled_qty;
                    let match_qty = remaining.min(resting_qty);

                    level.total_qty -= match_qty;
                    remaining -= match_qty;
                    maker_order.filled_qty += match_qty;

                    matches.push(Match {
                        taker: order.user_id,
                        maker: maker_order.user_id,
                        maker_order_id: maker_order.order_id,
                        price: best_price,
                        qty: match_qty,
                    });

                    if maker_order.filled_qty == maker_order.qty {
                        let done = level.orders.pop_front().unwrap();
                        removed_ids.push(done.order_id);
                    }
                }

                (level.total_qty == 0, removed_ids)
            };

            for id in removed_ids {
                self.index.remove(&id);
            }
            if remove_level {
                self.levels_mut(maker_side).remove(&best_price);
            }
        }

        if remaining > 0 {
            let open_order = Order {
                order_id: order.order_id,
                user_id: order.user_id,
                price: order.price,
                qty: remaining,
                filled_qty: 0,
            };
            self.index.insert(
                open_order.order_id,
                OrderLoc {
                    side: order_type,
                    price: open_order.price,
                },
            );

            let level = self.levels_mut(order_type).entry(order.price).or_insert(PriceLevel {
                total_qty: 0,
                orders: VecDeque::new(),
            });
            level.total_qty += remaining;
            level.orders.push_back(open_order);
        }

        Ok(CreateOrderReponse {
            order_id: order.order_id,
            matches,
            filled_qty: order.qty - remaining,
            remaining_qty: remaining,
            cancelled_orders,
        })
    }

    fn next_crossing_price(&self, taker_side: OrderType, limit_price: u32) -> Option<u32> {
        match taker_side {
            OrderType::Bid => self
                .asks
                .keys()
                .next()
                .copied()
                .filter(|&best_ask| best_ask <= limit_price),
            OrderType::Ask => self
                .bids
                .keys()
                .next_back()
                .copied()
                .filter(|&best_bid| best_bid >= limit_price),
        }
    }

    fn levels_mut(&mut self, side: OrderType) -> &mut BTreeMap<u32, PriceLevel> {
        match side {
            OrderType::Bid => &mut self.bids,
            OrderType::Ask => &mut self.asks,
        }
    }

    pub fn restore_order(&mut self, order: Order, side: OrderType) {
        let remaining = order.qty.saturating_sub(order.filled_qty);
        if remaining == 0 {
            return;
        }
        self.index.insert(
            order.order_id,
            OrderLoc {
                side,
                price: order.price,
            },
        );
        let level = self.levels_mut(side).entry(order.price).or_insert(PriceLevel {
            total_qty: 0,
            orders: VecDeque::new(),
        });
        level.total_qty += remaining;
        level.orders.push_back(order);
    }

    pub fn cancel(&mut self, user_id: Uuid, order_id: Uuid) -> Option<CancelledOrder> {
        let loc = *self.index.get(&order_id)?;
        let symbol = self.symbol.clone();
        let cancelled = {
            let levels = self.levels_mut(loc.side);
            let level = levels.get_mut(&loc.price)?;
            let pos = level.orders.iter().position(|o| o.order_id == order_id)?;
            if level.orders[pos].user_id != user_id {
                return None;
            }
            let order = level.orders.remove(pos).unwrap();
            let remaining_qty = order.qty - order.filled_qty;
            level.total_qty -= remaining_qty;
            if level.total_qty == 0 {
                levels.remove(&loc.price);
            }
            CancelledOrder {
                order_id,
                user_id: order.user_id,
                symbol,
                side: loc.side,
                price: order.price,
                remaining_qty,
            }
        };
        self.index.remove(&order_id);
        Some(cancelled)
    }

    pub fn depth(&self) -> Depth {
        Depth {
            symbol: self.symbol.clone(),
            bids: self
                .bids
                .iter()
                .rev()
                .map(|(price, level)| DepthLevel {
                    price: *price,
                    qty: level.total_qty,
                })
                .collect(),
            asks: self
                .asks
                .iter()
                .map(|(price, level)| DepthLevel {
                    price: *price,
                    qty: level.total_qty,
                })
                .collect(),
        }
    }

    pub fn open_orders(&self, user_id: Uuid) -> Vec<OpenOrder> {
        let mut orders = Vec::new();
        for level in self.bids.values() {
            for order in &level.orders {
                if order.user_id == user_id {
                    orders.push(open_order(order, &self.symbol, OrderType::Bid));
                }
            }
        }
        for level in self.asks.values() {
            for order in &level.orders {
                if order.user_id == user_id {
                    orders.push(open_order(order, &self.symbol, OrderType::Ask));
                }
            }
        }
        orders
    }
}

fn open_order(order: &Order, symbol: &str, side: OrderType) -> OpenOrder {
    OpenOrder {
        order_id: order.order_id,
        user_id: order.user_id,
        symbol: symbol.to_string(),
        side,
        price: order.price,
        qty: order.qty,
        filled_qty: order.filled_qty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order_for(user_id: Uuid, price: u32, qty: u32) -> Order {
        Order {
            order_id: Uuid::new_v4(),
            user_id,
            price,
            qty,
            filled_qty: 0,
        }
    }

    fn order(price: u32, qty: u32) -> Order {
        order_for(Uuid::new_v4(), price, qty)
    }

    #[test]
    fn zero_price_or_qty_returns_error() {
        let mut book = Orderbook::new("SOL".into());
        assert_eq!(
            book.create_order(order(0, 5), OrderType::Bid).unwrap_err(),
            OrderbookError::InvalidOrder("price and qty must be greater than 0")
        );
        assert_eq!(
            book.create_order(order(100, 0), OrderType::Ask).unwrap_err(),
            OrderbookError::InvalidOrder("price and qty must be greater than 0")
        );
    }

    #[test]
    fn bid_does_not_cross_a_higher_ask() {
        let mut book = Orderbook::new("SOL".into());
        book.create_order(order(100, 5), OrderType::Ask).unwrap();
        let res = book.create_order(order(90, 5), OrderType::Bid).unwrap();
        assert!(res.matches.is_empty());
        assert_eq!(res.filled_qty, 0);
        assert_eq!(res.remaining_qty, 5);
        assert_eq!(book.bids.get(&90).unwrap().total_qty, 5);
    }

    #[test]
    fn bid_fills_at_the_ask_price() {
        let mut book = Orderbook::new("SOL".into());
        book.create_order(order(100, 4), OrderType::Ask).unwrap();
        let res = book.create_order(order(110, 10), OrderType::Bid).unwrap();
        assert_eq!(res.filled_qty, 4);
        assert_eq!(res.remaining_qty, 6);
        assert_eq!(res.matches[0].price, 100);
        assert_eq!(book.bids.get(&110).unwrap().total_qty, 6);
        assert!(book.asks.is_empty());
    }

    #[test]
    fn cancel_removes_the_resting_order() {
        let mut book = Orderbook::new("SOL".into());
        let user_id = Uuid::new_v4();
        let created = book
            .create_order(order_for(user_id, 100, 5), OrderType::Ask)
            .unwrap();

        let cancelled = book.cancel(user_id, created.order_id).unwrap();
        assert_eq!(cancelled.remaining_qty, 5);
        assert_eq!(cancelled.price, 100);
        assert_eq!(cancelled.symbol, "SOL");
        assert!(book.asks.is_empty());
        assert!(book.cancel(user_id, created.order_id).is_none());
    }

    #[test]
    fn cancel_leaves_another_users_order() {
        let mut book = Orderbook::new("SOL".into());
        let owner = Uuid::new_v4();
        let created = book
            .create_order(order_for(owner, 100, 5), OrderType::Bid)
            .unwrap();
        assert!(book.cancel(Uuid::new_v4(), created.order_id).is_none());
        assert_eq!(book.bids.get(&100).unwrap().total_qty, 5);
    }

    #[test]
    fn partial_fill_can_be_cancelled_for_the_remainder() {
        let mut book = Orderbook::new("SOL".into());
        let seller = Uuid::new_v4();
        let buyer = Uuid::new_v4();
        let created = book
            .create_order(order_for(seller, 100, 10), OrderType::Ask)
            .unwrap();
        book.create_order(order_for(buyer, 100, 4), OrderType::Bid)
            .unwrap();

        let cancelled = book.cancel(seller, created.order_id).unwrap();
        assert_eq!(cancelled.remaining_qty, 6);
        assert!(book.asks.is_empty());
    }

    #[test]
    fn self_trade_cancels_resting_order_and_matches_other_users_behind_it() {
        let mut book = Orderbook::new("SOL".into());
        let self_user = Uuid::new_v4();
        let other_seller = Uuid::new_v4();

        let stale_ask = book
            .create_order(order_for(self_user, 100, 5), OrderType::Ask)
            .unwrap();
        book.create_order(order_for(other_seller, 100, 3), OrderType::Ask)
            .unwrap();

        let res = book
            .create_order(order_for(self_user, 100, 6), OrderType::Bid)
            .unwrap();

        assert_eq!(res.cancelled_orders.len(), 1);
        assert_eq!(res.cancelled_orders[0].order_id, stale_ask.order_id);
        assert_eq!(res.cancelled_orders[0].remaining_qty, 5);
        assert_eq!(res.filled_qty, 3);
        assert_eq!(res.remaining_qty, 3);
        assert_eq!(res.matches[0].maker, other_seller);
        assert!(book.asks.is_empty());
        assert_eq!(book.bids.get(&100).unwrap().total_qty, 3);
        assert!(book.cancel(self_user, stale_ask.order_id).is_none());
    }

    #[test]
    fn depth_lists_best_prices_first() {
        let mut book = Orderbook::new("SOL".into());
        book.create_order(order(100, 2), OrderType::Bid).unwrap();
        book.create_order(order(90, 3), OrderType::Bid).unwrap();
        book.create_order(order(110, 4), OrderType::Ask).unwrap();
        book.create_order(order(120, 1), OrderType::Ask).unwrap();

        let depth = book.depth();
        assert_eq!(depth.symbol, "SOL");
        assert_eq!(depth.bids[0].price, 100);
        assert_eq!(depth.bids[1].price, 90);
        assert_eq!(depth.asks[0].price, 110);
        assert_eq!(depth.asks[0].qty, 4);
    }
}
