# architecture

## processes

the backend runs as two systemd units on the app host.

- `zutility-be` — axum api, order state machine, payment detection, webhooks, and background jobs.
- `zutility-dispatch` — stateless provider gateway. no database. holds the outbound provider credentials and the dispatch sealing key. listens on `/run/zutility/dispatch.sock` and the api is its only client.

provider webhooks stay inbound in the api. the gateway only makes outbound calls.

## order lifecycle

1. the client reads `GET /api/v1/catalogue` and picks a product.
2. a normal order is created with `POST /api/v1/orders/create`. it gets its own shielded deposit address and a ZEC amount locked to the current rate.
3. a sealed product goes through `POST /api/v1/orders/intent`, browser-side HPKE sealing, `POST /api/v1/dispatch/validate`, then `POST /api/v1/orders/create` with the attestation.
4. the orchestrator scans wallet notes each tick, credits only the order's own address, counts confirmations, and dispatches through the gateway.
5. the order page streams status over the websocket at `GET /api/v1/orders/{id}/stream`.

transitions are compare-and-set. a restart or a double tick cannot move an order twice.

## sealed dispatch

for products with `sealed_dispatch = true`:

- the browser fetches the gateway public key from `GET /api/v1/dispatch/keys`.
- the api issues a short-lived intent with a nonce and a rate snapshot.
- the browser builds the AAD and seals the identifier to the gateway with HPKE. the AAD binds intent, nonce, user, product, slug, country, variation, meter type, amount, currency, key id and intent time.
- the api relays the ciphertext to the gateway for validation. the gateway decrypts, checks the provider, and signs an Ed25519 attestation over the intent, key id, ciphertext hash, validity, masked reference, masked name hash and expiry.
- the api stores the ciphertext, the AAD bytes and the masked reference, consumes the intent in the same transaction as the order insert, and never sees the plaintext.
- at dispatch the gateway decrypts again, calls the provider, and returns only the provider reference, status and token.

the intent is single use. a copied blob fails to open because the order, user and amount are in the AAD. sealed products ship dark until a catalogue row is flipped.

## at rest

the school fee RRR, delivery token, masked name and inputs are encrypted with a per-row 256-bit data key, wrapped by a master key. the order id and field name are bound as additional authenticated data, so a value cannot move between rows.

- an HMAC blind index replaces the plaintext unique index for the duplicate-RRR guard.
- the backfill seals legacy rows, clears `vtpass_request_id` and `provider_transaction_id`, and redacts the RRR from `audit_log.detail.reference`.
- retention nulls the envelope after the dispute window, which makes the ciphertext permanently unreadable while the order row survives.

## backend

- **api layer** — axum handlers, JWT access and refresh tokens, CSRF, admin middleware, CORS.
- **order engine** — orchestrator loop, state machine, compare-and-set transitions.
- **payment detection** — zingolib note scan grouped by deposit address. an order is credited only by a note sent to its own address.
- **confirmations** — counted from the note block height, using the shielded and transparent thresholds.
- **gifts** — prepaid utility gifts with a public claim link, claim window, and a fallback recipient.
- **zcash** — zingolib against lightwalletd against a Zakura full node.
- **provider gateway** — separate process, no database, Unix socket. Inlomax, VTPass, Remita Collections, DT One.
- **rates** — ZEC/USD median from CoinGecko, Bitfinex, Kraken and Coinbase, plus African FX from `open.er-api.com`. each refresh writes a snapshot.
- **notifications** — per-user rows created at order transitions.
- **database** — PostgreSQL 16, sqlx, append-only migrations.

## frontend

Next.js 16, React 19, TypeScript, Tailwind 4, zustand, zod.

- `app/(marketing)` — landing, how-it-works, support, waitlist.
- `app/(auth)` — login, signup, password flows, verification.
- `app/(app)` — dashboard, pay flow, order detail, gifts, history, settings, subscriptions, OTC, P2P.
- `app/gift/[code]` — public claim page, no account needed.
- `lib/sealed.ts` — HPKE key import, AAD encoding and sealing for sealed products.

## communication

REST plus a WebSocket for order updates. nginx terminates TLS and proxies to the API. auth uses HTTP-only cookies: `access_token`, `refresh_token`, and a double-submit `csrf_token`.

## infrastructure

- AWS EC2 in `us-east-1`: an app host and a mainnet node host.
- app host: API, provider gateway, PostgreSQL, nginx, certbot.
- node host: Zakura full node and lightwalletd.
- frontend: Vercel.
- monitoring: CloudWatch namespace `zutility/mainnet`, with node metrics pushed by a systemd timer.

## deploy

push to `master` touching `zutility-be/**` or `deploy/**` triggers the backend workflow.

1. package the source and deploy scripts, upload to S3.
2. the app host downloads, verifies the checksum, builds release binaries, and applies migrations.
3. install `zutility-be` and, when present, `zutility-dispatch`. restart the gateway first and fail the deploy if it does not come up.
4. restart the API and wait for `GET /ops/health/ready`.
5. on failure, restore the previous API binary.

keys live under `/etc/zutility/keys`, mode 0400, owned by `zutility`.
