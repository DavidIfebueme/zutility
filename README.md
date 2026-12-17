<p align="center">
  <img src="assets/readme/logo.png" alt="zutility" width="170" />
</p>

<p align="center">
  make payments with zcash
</p>

<p align="center">
  <a href="https://zutility.xyz"><img alt="Live on mainnet" src="https://img.shields.io/badge/status-mainnet-f4b728?style=flat-square"></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-14130f?style=flat-square&logo=rust&logoColor=white">
  <img alt="Axum" src="https://img.shields.io/badge/Axum-0.8-14130f?style=flat-square">
  <img alt="PostgreSQL" src="https://img.shields.io/badge/PostgreSQL-16-336791?style=flat-square&logo=postgresql&logoColor=white">
  <img alt="Next.js" src="https://img.shields.io/badge/Next.js-16-14130f?style=flat-square&logo=nextdotjs&logoColor=white">
  <img alt="TypeScript" src="https://img.shields.io/badge/TypeScript-5-3178c6?style=flat-square&logo=typescript&logoColor=white">
  <img alt="Zcash" src="https://img.shields.io/badge/Zcash-NU7-f4b728?style=flat-square&logo=zcash&logoColor=black">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-14130f?style=flat-square">
</p>

![zutility homepage showing an Airtel data order with its exact ZEC amount and expiry](assets/readme/home-hero.webp)

## What zutility does

zutility turns a bill into a single Zcash payment. You pick the service, enter the account number, and get one deposit address with one exact ZEC amount. Send that amount from any Zcash wallet, and the top-up, token, or subscription is delivered after the network confirms the payment.

No account approval, no identity documents, no card on file. Each order gets its own address, so a payment can only ever credit the order it was quoted for.

## Architecture

```mermaid
flowchart LR
    FE["Next.js app<br/>app router, Tailwind, zustand"]
    BE["Rust API<br/>axum, sqlx, tokio"]
    GW["Provider gateway<br/>stateless, no database"]
    DB[("PostgreSQL")]
    W["zingolib wallet"]
    IDX["lightwalletd"]
    NODE["Zakura full node"]
    P1["Inlomax"]
    P2["VTPass"]
    P3["Remita Collections"]
    P4["DT One"]

    FE -->|REST, WebSocket, HPKE-sealed payloads| BE
    BE --> DB
    BE -->|Unix socket| GW
    GW --> P1
    GW --> P2
    GW --> P3
    GW --> P4
    BE --> W
    W --> IDX
    IDX --> NODE
```

- **Order engine.** One row per order, driven by a state machine. Transitions are compare-and-set, so a restart or a double tick cannot move an order twice.
- **Payment detection.** The orchestrator scans wallet notes once per tick and groups them by recipient address. An order is credited only by a note sent to its own address, never by a timestamp scan.
- **Confirmations.** Counted from the block height of the note. Order state moves once the threshold is reached, not when the wallet first sees the note.
- **Provider gateway.** Every outbound provider call runs in a separate stateless process over a Unix socket. The API holds no provider credentials, and the gateway holds no database handle. A gateway failure fails the deploy rather than shipping an API that cannot dispatch.
- **Sealed dispatch.** For products marked `sealed_dispatch`, the browser seals the customer identifier to the gateway with HPKE. The API stores ciphertext, a server-issued intent binds it to one user, product and amount, and an Ed25519 attestation proves the account was validated before the order was created. The gateway decrypts only at the provider call. It ships dark.
- **At rest.** The school fee RRR, delivery token, masked name and inputs are encrypted with a per-row data key wrapped by a master key. A blind index keeps the duplicate-RRR guard. A backfill seals old rows and clears every plaintext copy, including the audit reference.
- **Gifts.** A prepaid utility gift with a claim link, a claim window, and a fallback recipient if nobody claims it.
- **Rates.** A ZEC/USD median from CoinGecko, Bitfinex, Kraken and Coinbase, plus African FX rates, with snapshots, so every order stores the rate it was quoted at.

## Built with

| Layer | Choice |
| --- | --- |
| Backend | Rust 2024, axum 0.8, sqlx 0.8, tokio |
| Database | PostgreSQL 16 |
| Zcash | zingolib 8.0.0 (NU7), lightwalletd, Zakura |
| Frontend | Next.js 16, React 19, TypeScript 5, Tailwind 4 |
| State | zustand, zod at form boundaries |
| Providers | Inlomax, VTPass, Remita Collections, DT One |
| Provider dispatch | stateless gateway over a Unix socket |
| Infrastructure | AWS EC2, nginx, systemd, Vercel |
| Payments | ZEC, shielded |

## Repository layout

```text
zutility/
├── zutility-be/          Rust API, order engine, payment detection
│   ├── src/
│   │   ├── bin/dispatch.rs   provider gateway binary
│   │   ├── dispatch/     gateway protocol, client, sealing, keys
│   │   ├── domain/       order state machine, gifts, money, secrets
│   │   ├── http/         handlers, middleware, auth
│   │   ├── integrations/ zcash, Inlomax, VTPass, Remita, DT One
│   │   ├── runtime/      orchestrator and background workers
│   │   └── db/           queries and transactions
│   ├── migrations/       append-only SQL migrations
│   └── tests/            integration and fixture tests
├── zutility-fe/          Next.js app
│   ├── app/(marketing)/  landing and public pages
│   ├── app/(app)/        dashboard, pay flow, gifts, history
│   ├── components/       UI and marketing components
│   └── lib/              API client, types, helpers, HPKE sealing
├── deploy/               node and service units
└── docs/                 architecture and API reference
```

## Running locally

**Prerequisites.** Rust 1.85 or newer, Node 20 or newer, PostgreSQL 16.

### Backend

```bash
cd zutility-be
cp .env.example .env          # database URL, JWT secret, provider keys
cargo run
```

The API listens on `127.0.0.1:3001`. `GET /ops/health/ready` reports database, wallet, indexer, rate and job health.

Provider calls go through the gateway, so run it in a second terminal:

```bash
cd zutility-be
DISPATCH_SOCKET=/run/zutility/dispatch.sock cargo run --bin dispatch
```

Without it, validate and purchase fail closed.

For local work without a real indexer, set `ZCASH_BACKEND=mock`. Production refuses to start without a real backend or on a chain mismatch.

### Frontend

```bash
cd zutility-fe
npm install
npm run dev
```

Point it at the API:

```bash
NEXT_PUBLIC_API_URL=http://127.0.0.1:3001
NEXT_PUBLIC_WS_URL=ws://127.0.0.1:3001
```

### Environment

The backend reads its configuration from the environment. `zutility-be/.env.example` lists every variable, including:

| Variable | Purpose |
| --- | --- |
| `DATABASE_URL` | Postgres connection string |
| `JWT_SECRET`, `ORDER_TOKEN_HMAC_SECRET`, `IP_HASH_SECRET` | session signing, order tokens, and IP hashing |
| `ZCASH_BACKEND` | `librustzcash`, `zingolib`, `rpc`, or `mock` |
| `ZCASH_NETWORK` | `testnet` or `mainnet` |
| `ZCASH_INDEXER_URI`, `ZCASH_WALLET_DIR`, `ZCASH_SEED_FILE` | librustzcash lightwalletd endpoint, wallet database directory, and existing seed file |
| `ZCASH_WALLET_BIRTHDAY`, `ZCASH_INIT_TIMEOUT_SECONDS`, `ZCASH_SYNC_*` | librustzcash scan start, startup timeout, and retry settings |
| `ZINGO_INDEXER_URI`, `ZINGO_WALLET_DIR` | legacy zingolib lightwalletd endpoint and wallet directory |
| `REQUIRED_CONFS_SHIELDED`, `REQUIRED_CONFS_TRANSPARENT` | confirmation thresholds |
| `INLOMAX_*`, `VTPASS_*`, `REMITA_COLLECTIONS_*`, `DTONE_*` | provider credentials |
| `DISPATCH_SOCKET` | Unix socket the API and gateway share |
| `DISPATCH_SEAL_KEY_FILE`, `DISPATCH_ATTEST_KEY_FILE` | gateway private keys, mode 0400 |
| `DISPATCH_SEAL_PUBLIC_KEY_FILE`, `DISPATCH_ATTEST_PUBLIC_KEY_FILE` | API public keys |
| `DISPATCH_SEAL_KID` | published key id, for example `2026-12-a` |
| `SECRETS_KEK_FILE`, `SECRETS_HMAC_KEY_FILE` | at-rest master keys, mode 0400 |
| `SECRETS_RETENTION_DAYS`, `SECRETS_BACKFILL` | shred window and one-time backfill switch |

## Tests

```bash
# a local, disposable database for the DB-backed suites
docker run -d --name zutility-pg-test \
  -e POSTGRES_PASSWORD=test -e POSTGRES_DB=zutility_test \
  -p 127.0.0.1:55432:5432 postgres:16-alpine

# backend: unit, domain, config, fixtures
cd zutility-be
TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:55432/zutility_test \
  cargo test -- --test-threads=1

# frontend types and lint
cd zutility-fe
npx tsc --noEmit
npm run lint
```

The DB suites share one database, so run the backend suite with `--test-threads=1`.

The test database is local and disposable. The `test` password exists only inside that container, the port binds to loopback, and production credentials never live in the repo.

Migrations are append-only. Add a new file rather than editing an applied one.

## Status

Live on Zcash mainnet at [zutility.xyz](https://zutility.xyz). The catalogue covers 28 Nigerian products across airtime, data, TV, electricity, WAEC, and school fees.

## Documentation

- [`docs/Architecture.md`](docs/Architecture.md) for the system design
- [`docs/API-Reference.md`](docs/API-Reference.md) for the HTTP and WebSocket surface

## License

MIT. See [LICENSE](LICENSE).
