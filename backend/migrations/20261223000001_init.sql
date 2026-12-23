CREATE TABLE users (
    id UUID PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    password TEXT NOT NULL
);

CREATE TABLE balances (
    user_id UUID NOT NULL REFERENCES users(id),
    asset TEXT NOT NULL CHECK (btrim(asset) <> ''),
    available BIGINT NOT NULL DEFAULT 0 CHECK (available >= 0),
    locked BIGINT NOT NULL DEFAULT 0 CHECK (locked >= 0),
    PRIMARY KEY (user_id, asset)
);

CREATE TABLE orders (
    order_id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id),
    symbol TEXT NOT NULL CHECK (btrim(symbol) <> ''),
    side TEXT NOT NULL CHECK (side IN ('Bid', 'Ask')),
    price BIGINT NOT NULL CHECK (price > 0),
    qty BIGINT NOT NULL CHECK (qty > 0),
    filled_qty BIGINT NOT NULL DEFAULT 0 CHECK (filled_qty >= 0 AND filled_qty <= qty),
    status TEXT NOT NULL CHECK (status IN ('open', 'partially_filled', 'filled', 'cancelled')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_orders_user_symbol
    ON orders (user_id, symbol);

-- Supports rebuilding resting orderbooks in FIFO price-time order on restart.
CREATE INDEX idx_orders_resting
    ON orders (symbol, created_at)
    WHERE status IN ('open', 'partially_filled');
