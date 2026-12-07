# api reference

base url: `https://api.zutility.xyz`

## authentication

access and refresh tokens are HTTP-only cookies (`access_token`, `refresh_token`). every non-GET request to a protected route needs the CSRF header `x-csrf-token` matching the `csrf_token` cookie and the JWT claim.

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/auth/register` | register |
| POST | `/api/v1/auth/login` | login |
| POST | `/api/v1/auth/logout` | logout |
| POST | `/api/v1/auth/refresh` | refresh the access token |
| GET | `/api/v1/auth/me` | current user |
| POST | `/api/v1/auth/verify-email` | verify email |
| POST | `/api/v1/auth/resend-verification` | resend verification |
| POST | `/api/v1/auth/forgot-password` | request password reset |
| POST | `/api/v1/auth/reset-password` | reset password |
| POST | `/api/v1/auth/profile` | update display name and currency |
| POST | `/api/v1/auth/change-password` | change password |
| POST | `/api/v1/auth/delete-account` | soft-delete the account |

## catalogue

| method | path | description |
|--------|------|-------------|
| GET | `/api/v1/catalogue` | countries, products, prices, required fields, `sealed_dispatch` |

The catalogue replaces the old `/api/v1/utilities` list and is public.

## utilities

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/utilities/{slug}/validate` | validate an account, meter or RRR. authenticated. body `{reference, meter_type?, currency?}` |
| GET | `/api/v1/utilities/{slug}/variations` | variations for a product |

Validate returns a masked account name. The legacy GET form is removed.

## orders

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/orders/create` | create an order. sealed products send `intent_id`, `kid`, `enc`, `ciphertext`, `valid`, `masked_ref`, `masked_name`, `attestation` |
| POST | `/api/v1/orders/intent` | short-lived intent for a sealed order |
| GET | `/api/v1/orders/{id}` | order status, settlement, token, receipt |
| GET | `/api/v1/orders/history` | the signed-in user's orders |
| POST | `/api/v1/orders/{id}/access-token` | issue a fresh order access token |
| POST | `/api/v1/orders/{id}/cancel` | cancel an unpaid order |
| GET | `/api/v1/orders/{id}/stream` | WebSocket order updates |

## dispatch

| method | path | description |
|--------|------|-------------|
| GET | `/api/v1/dispatch/keys` | published sealing and attestation public keys |
| POST | `/api/v1/dispatch/validate` | sealed validation. authenticated. body `{intent_id, kid, enc, ciphertext}` |

## gifts

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/gifts` | create a gift and its order |
| GET | `/api/v1/gifts` | gifts sent by the current user |
| GET | `/api/v1/gifts/{code}` | public gift preview |
| POST | `/api/v1/gifts/{code}/claim` | claim a gift with the recipient account |
| POST | `/api/v1/gifts/{id}/rotate-code` | issue a fresh gift link |
| POST | `/api/v1/gifts/{id}/cancel` | cancel an unpaid gift |

Limits: 100,000 naira per gift, 500,000 naira outstanding per sender, a claim window from 12 hours to 7 days. School fees are excluded.

## notifications

| method | path | description |
|--------|------|-------------|
| GET | `/api/v1/notifications` | list notifications |
| GET | `/api/v1/notifications/unread-count` | unread count |
| POST | `/api/v1/notifications/{id}/read` | mark one as read |
| POST | `/api/v1/notifications/mark-all-read` | mark all as read |

## rates

| method | path | description |
|--------|------|-------------|
| GET | `/api/v1/rates/current` | current ZEC/NGN, ZEC/USD and FX quotes |

## waitlist

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/waitlist/join` | join the waitlist |
| POST | `/api/v1/waitlist/verify` | verify the waitlist email |
| POST | `/api/v1/waitlist/resend` | resend the verification |
| GET | `/api/v1/waitlist/stats` | public counts |

## support

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/support` | send a support message |

## webhooks

| method | path | description |
|--------|------|-------------|
| POST | `/api/v1/webhooks/inlomax` | Inlomax callback |
| POST | `/api/v1/webhooks/vtpass` | VTPass callback |
| POST | `/api/v1/webhooks/remita` | Remita callback |
| POST | `/api/v1/webhooks/dtone` | DT One callback |

## operations

The ops routes are not part of the customer API.

| method | path | description |
|--------|------|-------------|
| GET | `/ops/health/live` | liveness |
| GET | `/ops/health/ready` | database, Zcash, rate and job readiness |
| GET | `/ops/metrics` | Prometheus metrics |
| GET | `/ops/alerts` | current alert states |
| GET | `/ops/openapi.json` | OpenAPI document |
| GET | `/ops/docs` | API docs UI |
| GET | `/ops/admin/wallet/balance` | wallet balance, `x-admin-secret` |
| POST | `/ops/orders/{id}/reveal` | reveal a sealed identifier, `x-admin-secret`, audited |
