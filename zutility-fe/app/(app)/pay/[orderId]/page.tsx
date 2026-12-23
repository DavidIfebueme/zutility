"use client"

import * as React from "react"
import Link from "next/link"
import { useParams, useRouter, useSearchParams } from "next/navigation"
import { QRCodeSVG } from "qrcode.react"
import { AlertTriangle, ArrowLeft, Check, Clock, ExternalLink, Gift, Loader2, RotateCcw, Share2, TimerOff, X } from "lucide-react"
import { toast } from "sonner"
import { Button } from "@/components/ui/button"
import { CopyField } from "@/components/ui/copy-field"
import { Stepper } from "@/components/ui/stepper"
import { CountdownTimer } from "@/components/ui/countdown-timer"
import { ConfirmationProgress } from "@/components/ui/confirmation-progress"
import { useOrderStore } from "@/store/order"
import { useAuthStore } from "@/store/auth"
import { useOrderStream } from "@/lib/hooks/useOrderStream"
import { PaymentPausedNotice } from "@/components/payment-paused"
import { PAYMENTS_PAUSED } from "@/lib/maintenance"
import { apiGet, ApiRequestError } from "@/lib/api"
import { cn, formatZEC } from "@/lib/utils"
import { formatAmount, formatDisplay, isCurrencyCode } from "@/lib/currency"
import { getStatusMeta, isClosed as isClosedStatus, STATUS_TONE_CLASS } from "@/lib/order-status"
import type {
  CatalogueResponse,
  CreateOrderResponse,
  OrderStatus,
  OrderStatusResponse,
  SettlementCurrency,
} from "@/lib/types"
import { findProductBySlug } from "@/lib/catalogue"
import { loadCatalogue } from "@/lib/catalogue-cache"

function getCompletionInfo(
  utilityType: string,
  fulfilmentKind: string
): { title: string; description: string; tokenLabel: string; showsToken: boolean } {
  const showsToken = fulfilmentKind === "pin" || utilityType === "electricity"
  switch (utilityType) {
    case "airtime":
      return {
        title: "Airtime delivered",
        description: "The phone number has been topped up.",
        tokenLabel: "Reference",
        showsToken,
      }
    case "data":
      return {
        title: "Data bundle activated",
        description: "The bundle is active on the number you provided.",
        tokenLabel: "Reference",
        showsToken,
      }
    case "dstv":
    case "gotv":
    case "startimes":
    case "showmax":
    case "television":
      return {
        title: "Subscription renewed",
        description: "The TV subscription has been renewed.",
        tokenLabel: "Reference",
        showsToken,
      }
    case "electricity":
      return {
        title: "Meter token ready",
        description: "Enter the token on the meter to load the units.",
        tokenLabel: "Meter token",
        showsToken,
      }
    case "waec":
    case "jamb":
      return {
        title: "PIN delivered",
        description: "Use the PIN on the official portal.",
        tokenLabel: "PIN",
        showsToken,
      }
    case "school_fees":
      return {
        title: "School fees paid",
        description: "The school fees payment has been confirmed.",
        tokenLabel: "Payment reference",
        showsToken,
      }
    case "ai_credit":
      return {
        title: "AI credits added",
        description: "Open Settings, AI access to create an API key and use the inference endpoint.",
        tokenLabel: "Reference",
        showsToken: false,
      }
    default:
      return {
        title: "Order delivered",
        description: "The utility has been delivered.",
        tokenLabel: "Token or PIN",
        showsToken,
      }
  }
}

function billerName(slug: string): string {
  return slug
    .replace(/[-_]+/g, " ")
    .replace(/\b\w/g, (letter) => letter.toUpperCase())
}

function TransactionId({ txid }: { txid: string | null | undefined }) {
  if (!txid) return null
  return (
    <div className="rounded-md border border-line bg-paper px-4 py-3">
      <p className="label-xs text-muted">Transaction ID</p>
      <p className="num mt-1 select-all break-all text-[12px] text-ink">{txid}</p>
    </div>
  )
}

function formatSettlement(settlement: SettlementCurrency | null): string | null {
  if (!settlement) return null
  const amount = Number(settlement.amount)
  if (isCurrencyCode(settlement.currency) && Number.isFinite(amount)) {
    return formatAmount(amount, settlement.currency)
  }
  return `${settlement.amount} ${settlement.currency}`
}

function fromStatus(status: OrderStatusResponse): CreateOrderResponse {
  return {
    order_id: status.order_id,
    deposit_address: status.deposit_address,
    zec_amount: status.zec_amount,
    expires_at: status.expires_at,
    qr_data: status.qr_data,
    required_confirmations: status.required_confirmations,
    address_type: status.address_type,
    utility_slug: status.utility_slug,
  }
}

async function tryNativeShare(url: string): Promise<boolean> {
  if (typeof navigator === "undefined" || !navigator.share) return false

  try {
    await navigator.share({ title: "A utility gift from zutility", url })
    return true
  } catch {
    return false
  }
}

export default function OrderPage() {
  return (
    <React.Suspense fallback={null}>
      <OrderPageContent />
    </React.Suspense>
  )
}

function OrderPageContent() {
  const params = useParams()
  const router = useRouter()
  const searchParams = useSearchParams()
  const orderId = params.orderId as string

  const { user } = useAuthStore()
  const { activeOrder, activeOrderUserId, clearActiveOrder } = useOrderStore()
  const [recoveredOrder, setRecoveredOrder] = React.useState<CreateOrderResponse | null>(null)
  const [recoveredToken, setRecoveredToken] = React.useState<string | null>(null)
  const [orderSnapshot, setOrderSnapshot] = React.useState<OrderStatusResponse | null>(null)
  const [catalogue, setCatalogue] = React.useState<CatalogueResponse | null>(null)
  const requestedOrder = React.useRef(false)
  const [expiredForOrder, setExpiredForOrder] = React.useState<string | null>(null)
  const [recoveryError, setRecoveryError] = React.useState(false)
  const [recoveryDenied, setRecoveryDenied] = React.useState(false)
  const [notFound, setNotFound] = React.useState(false)
  const [recoveryAttempt, setRecoveryAttempt] = React.useState(0)

  const expiredLocally = expiredForOrder === orderId

  const refreshSnapshot = React.useCallback(() => {
    if (!orderId) return
    apiGet<OrderStatusResponse>(`/api/v1/orders/${orderId}`)
      .then((next) => {
        setOrderSnapshot(next)
        if (next.status === "awaiting_payment") {
          setExpiredForOrder((current) => (current === orderId ? null : current))
        }
      })
      .catch(() => {})
  }, [orderId])

  React.useEffect(() => {
    loadCatalogue()
      .then(setCatalogue)
      .catch(() => {})
  }, [])

  const isCurrentOrder = activeOrder?.order_id === orderId && activeOrderUserId === user?.id
  const order = isCurrentOrder ? activeOrder : recoveredOrder
  const currentSnapshot = orderSnapshot?.order_id === orderId ? orderSnapshot : null

  const giftCode = searchParams.get("gift")
  const giftPath = giftCode ? `/gift/${giftCode}` : null
  React.useEffect(() => {
    if (isCurrentOrder || recoveredOrder || requestedOrder.current || !orderId) return

    requestedOrder.current = true
    setRecoveryError(false)
    setRecoveryDenied(false)
    setNotFound(false)
    apiGet<OrderStatusResponse>(`/api/v1/orders/${orderId}`)
      .then((status) => {
        setRecoveredToken(status.delivery_token)
        setOrderSnapshot(status)
        setRecoveredOrder(fromStatus(status))
      })
      .catch((error) => {
        requestedOrder.current = false
        if (error instanceof ApiRequestError && error.status === 404) {
          setNotFound(true)
        } else if (error instanceof ApiRequestError && error.status === 403) {
          setRecoveryDenied(true)
        } else {
          setRecoveryError(true)
        }
      })
  }, [isCurrentOrder, recoveredOrder, orderId, recoveryAttempt])

  React.useEffect(() => {
    if (!isCurrentOrder || !activeOrder || !orderId) return

    let cancelled = false
    apiGet<OrderStatusResponse>(`/api/v1/orders/${orderId}`)
      .then((status) => {
        if (!cancelled) setOrderSnapshot(status)
      })
      .catch(() => {})

    return () => {
      cancelled = true
    }
  }, [isCurrentOrder, activeOrder, orderId])

  const {
    status: streamStatus,
    confirmations: streamConfirmations,
    latestEvent,
    isConnected,
  } = useOrderStream(order ? orderId : null)

  const baseStatus: OrderStatus = latestEvent
    ? streamStatus
    : currentSnapshot?.status ?? streamStatus
  const status: OrderStatus = baseStatus
  const expiryChecking = expiredLocally && status === "awaiting_payment"
  const confirmations = latestEvent
    ? streamConfirmations
    : currentSnapshot?.confirmations ?? streamConfirmations
  const totalReceived = currentSnapshot?.total_received ?? null

  React.useEffect(() => {
    if (!order || !latestEvent) return
    if (!["completed", "failed", "reversed", "flagged"].includes(latestEvent.event)) return
    refreshSnapshot()
  }, [latestEvent, order, refreshSnapshot])

  React.useEffect(() => {
    if (!order) return
    if (isConnected && !expiryChecking) return
    if (isClosedStatus(status)) return
    const timer = window.setInterval(refreshSnapshot, 8000)
    return () => window.clearInterval(timer)
  }, [order, isConnected, expiryChecking, status, refreshSnapshot])

  if (!order) {
    if (notFound) {
      return (
        <div className="flex flex-col items-center py-24 text-center">
          <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
          <h2 className="mt-4 text-2xl text-ink">Order not found</h2>
          <p className="mt-2 max-w-sm text-[13px] text-muted">
            This order does not exist, or your account does not have access to it. Open it from
            your order history.
          </p>
          <Button className="mt-6" onClick={() => router.push("/dashboard")}>
            Back to overview
          </Button>
        </div>
      )
    }
    if (recoveryDenied) {
      return (
        <div className="flex flex-col items-center py-24 text-center">
          <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
          <h2 className="mt-4 text-2xl text-ink">Order not available</h2>
          <p className="mt-2 max-w-sm text-[13px] text-muted">
            This order belongs to another account. Sign in to the account that created it, or open
            it from your order history.
          </p>
          <Button className="mt-6" onClick={() => router.push("/dashboard")}>
            Back to overview
          </Button>
        </div>
      )
    }
    if (recoveryError) {
      return (
        <div className="flex flex-col items-center py-24 text-center">
          <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
          <h2 className="mt-4 text-2xl text-ink">Could not load the order</h2>
          <p className="mt-2 max-w-sm text-[13px] text-muted">
            Check your connection and try again. The order has not changed.
          </p>
          <div className="mt-6 flex gap-2">
            <Button
              onClick={() => {
                requestedOrder.current = false
                setRecoveryAttempt((attempt) => attempt + 1)
              }}
            >
              Try again
            </Button>
            <Button variant="ghost" onClick={() => router.push("/dashboard")}>
              Back to overview
            </Button>
          </div>
        </div>
      )
    }
    return (
      <div className="flex flex-col items-center py-24 text-center">
        <Loader2 className="h-5 w-5 animate-spin text-muted" />
        <p className="mt-3 text-[13px] text-muted">Loading order…</p>
      </div>
    )
  }

  const biller =
    findProductBySlug(catalogue, order.utility_slug)?.name ?? billerName(order.utility_slug)
  const meta = getStatusMeta(status)
  const steps =
    status === "flagged_for_review"
      ? [
          { label: "Awaiting payment" },
          { label: "Confirming" },
          { label: "Dispatching" },
          { label: "In review" },
        ]
      : status === "reversed"
        ? [
            { label: "Awaiting payment" },
            { label: "Confirming" },
            { label: "Dispatching" },
            { label: "Reversed" },
          ]
        : [
            { label: "Awaiting payment" },
            { label: "Confirming" },
            { label: "Dispatching" },
            { label: "Delivered" },
          ]

  const stepIndex = (() => {
    switch (status) {
      case "awaiting_payment":
        return 0
      case "payment_detected":
        return 1
      case "payment_confirmed":
        return 2
      case "awaiting_claim":
        return 1
      case "utility_dispatching":
        return 2
      case "completed":
        return 4
      case "failed":
        return 2
      case "flagged_for_review":
        return 3
      case "expired":
        return -1
      case "cancelled":
        return -1
      case "reversed":
        return -1
      default: {
        const unhandled: never = status
        return unhandled
      }
    }
  })()

  const addressType = order.address_type
  const isClosed = isClosedStatus(status)
  const settlementLabel = formatSettlement(currentSnapshot?.settlement ?? null)
  const displayText = currentSnapshot
    ? formatDisplay(currentSnapshot.display, currentSnapshot.amount_ngn)
    : null
  const giftLocked = status === "awaiting_payment" || status === "payment_detected"
  const showGiftPanel =
    Boolean(giftPath) &&
    ["awaiting_payment", "payment_detected", "payment_confirmed", "awaiting_claim"].includes(
      status
    )

  const handleExpire = () => {
    if (status !== "awaiting_payment") return
    setExpiredForOrder(orderId)
    refreshSnapshot()
  }

  const shareGift = async () => {
    if (!giftPath || giftLocked) return
    const url = `${window.location.origin}${giftPath}`
    const shared = await tryNativeShare(url)
    if (shared) return
    await navigator.clipboard.writeText(url)
    toast.success("Gift link copied")
  }

  if (PAYMENTS_PAUSED && status === "awaiting_payment" && !expiryChecking) {
    return (
      <div className="mx-auto max-w-3xl">
        <PaymentPausedNotice detail="This order is still awaiting payment. Please do not send ZEC to this order while payments are paused. We will reopen payments shortly." />
      </div>
    )
  }

  return (
    <div className="mx-auto max-w-3xl space-y-5">
      <Link
        href="/dashboard"
        className="inline-flex min-h-11 items-center gap-1.5 text-[12px] text-muted transition-colors hover:text-ink"
      >
        <ArrowLeft className="h-3.5 w-3.5" />
        Back to overview
      </Link>

      <div className="rounded-lg border border-line bg-cream">
        <div className="flex flex-col gap-3 border-b border-line px-5 py-4 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <p className="label-xs text-muted">Receipt</p>
            <h1 className="mt-1 text-2xl text-ink">{biller}</h1>
            <p className="num mt-0.5 text-[11px] text-muted">{order.order_id}</p>
            {order.masked_service_ref && (
              <p className="num mt-0.5 text-[11px] text-muted">
                Account {order.masked_service_ref}
              </p>
            )}
          </div>
          <div className="flex flex-col items-start gap-1 sm:items-end">
            <span
              role="status"
              aria-live="polite"
              className={`inline-flex rounded-full border px-2.5 py-0.5 text-[11px] ${STATUS_TONE_CLASS[meta.tone]}`}
            >
              {meta.label}
            </span>
            <span className="text-[11px] capitalize text-muted">
              {addressType} address
              {!isConnected && !isClosed ? " · reconnecting" : ""}
            </span>
          </div>
        </div>

        <div className="border-b border-line px-5 py-4">
          <Stepper steps={steps} currentStep={stepIndex} />
        </div>

        <div className="grid gap-3 border-b border-line px-5 py-4 sm:grid-cols-3">
          <div>
            <p className="label-xs text-muted">Settlement</p>
            <p className="num mt-1 text-[13px] text-ink">{settlementLabel ?? "—"}</p>
          </div>
          <div>
            <p className="label-xs text-muted">Charged</p>
            <p className="num mt-1 text-[13px] text-ink">
              {displayText ? displayText.text : "—"}
              {displayText?.marker ? (
                <span className="ml-1 text-[10px] text-muted">{displayText.marker}</span>
              ) : null}
            </p>
          </div>
          <div>
            <p className="label-xs text-muted">You send</p>
            <p className="num mt-1 text-[13px] text-ink">{formatZEC(order.zec_amount)} ZEC</p>
          </div>
        </div>

        {currentSnapshot?.failure_message && (
          <div className="border-b border-line px-5 py-3">
            <p className="text-[12px] leading-relaxed text-muted">{currentSnapshot.failure_message}</p>
          </div>
        )}

        {showGiftPanel && giftPath && (
          <div className="border-b border-line bg-paper-2/60 px-5 py-4">
            <p className="flex items-center gap-1.5 text-[12px] font-medium text-gold-deep">
              <Gift className="h-3.5 w-3.5" />
              Gift link
            </p>
            <p className="mt-1 text-[12px] leading-relaxed text-muted">
              {giftLocked
                ? "The link unlocks when your payment confirms. Then you can send it to the recipient."
                : "Share this link. The recipient enters their own account, and the first claim wins."}
            </p>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <code
                className={cn(
                  "min-w-0 flex-1 truncate rounded-md border border-line bg-paper px-2.5 py-1.5 text-[11px] text-ink-2",
                  giftLocked && "select-none blur-[5px]"
                )}
                aria-hidden={giftLocked}
              >
                {giftPath}
              </code>
              <Button
                size="sm"
                variant="secondary"
                disabled={giftLocked}
                onClick={() => {
                  navigator.clipboard.writeText(`${window.location.origin}${giftPath}`)
                  toast.success("Gift link copied")
                }}
              >
                Copy
              </Button>
              <Button size="sm" disabled={giftLocked} onClick={shareGift}>
                <Share2 className="mr-1.5 h-3.5 w-3.5" />
                Share
              </Button>
            </div>
            {giftLocked && (
              <p className="mt-2 text-[11px] leading-relaxed text-muted">
                Available after {order.required_confirmations} confirmations.
              </p>
            )}
          </div>
        )}

        {expiryChecking && (
          <div className="flex flex-col items-start gap-3 p-6" role="status" aria-live="polite">
            <Loader2 className="h-5 w-5 animate-spin text-gold-deep" />
            <p className="text-lg text-ink">Checking the payment window</p>
            <p className="max-w-lg text-[13px] leading-relaxed text-ink-2">
              The countdown ended. We are checking the server for any payment before closing this
              order.
            </p>
            <Button variant="secondary" size="sm" onClick={refreshSnapshot}>
              Check now
            </Button>
          </div>
        )}

        {status === "awaiting_payment" && !expiryChecking && (
          <div className="grid gap-6 p-5 md:grid-cols-[200px_1fr] md:gap-8">
            <div className="flex flex-col items-center">
              <div className="rounded-md border border-line bg-paper p-3">
                <QRCodeSVG
                  value={order.qr_data}
                  size={168}
                  level="M"
                  bgColor="#fffdf7"
                  fgColor="#14130f"
                />
              </div>
              <p className="mt-3 text-center text-[11px] leading-relaxed text-muted">
                Scan with Zashi, Nighthawk, Zingo, or any Zcash wallet.
              </p>
              <p className="mt-2 flex items-center gap-1.5 text-[12px] text-muted">
                <Clock className="h-3.5 w-3.5" />
                Expires in
                <CountdownTimer expiresAt={order.expires_at} onExpire={handleExpire} />
              </p>
            </div>

            <div className="min-w-0 space-y-5">
              <div className="space-y-2">
                <CopyField label="Amount to send" value={`${formatZEC(order.zec_amount)} ZEC`} />
                <CopyField label="Deposit address" value={order.deposit_address} />
              </div>

              <div className="rounded-md border border-line bg-paper px-4 py-3">
                <p className="flex items-center gap-1.5 text-[12px] font-medium text-gold-deep">
                  <AlertTriangle className="h-3.5 w-3.5" />
                  Before you send
                </p>
                <ul className="mt-2 space-y-1.5 text-[12px] leading-relaxed text-ink-2">
                  <li>Send exactly the quoted amount. A short payment is not credited.</li>
                  <li>The sender pays the network fee. Do not subtract it from the amount.</li>
                  <li>
                    Delivery follows {order.required_confirmations} confirmations, about a minute.
                  </li>
                </ul>
              </div>
            </div>
          </div>
        )}

        {(status === "payment_detected" || status === "payment_confirmed") && (
          <div className="space-y-5 p-6">
            <ConfirmationProgress
              current={confirmations}
              required={order.required_confirmations}
            />
            {totalReceived && (
              <p className="text-[12px] text-muted">
                Received {formatZEC(totalReceived)} ZEC
              </p>
            )}
            <div>
              <p className="text-lg text-ink">
                {status === "payment_confirmed" ? "Payment confirmed" : "Confirming payment"}
              </p>
              <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                {status === "payment_confirmed"
                  ? "The payment is final on the Zcash network. The utility is being dispatched now."
                  : `The payment reached the deposit address. We are waiting for ${order.required_confirmations} confirmations before dispatch.`}
              </p>
            </div>
          </div>
        )}

        {status === "awaiting_claim" && (
          <div className="space-y-3 p-6">
            <div className="flex items-start gap-2.5">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-gold/10">
                <Gift className="h-4 w-4 text-gold-deep" />
              </span>
              <div>
                <p className="text-lg text-ink">Gift paid. Waiting to be claimed.</p>
                <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                  The payment is confirmed. Send the link to the recipient. When they claim it, the
                  utility is delivered to the account they enter.
                </p>
              </div>
            </div>
          </div>
        )}

        {status === "utility_dispatching" && (
          <div className="flex flex-col items-start gap-3 p-6">
            <Loader2 className="h-5 w-5 animate-spin text-gold-deep" />
            <p className="text-lg text-ink">Dispatching</p>
            <p className="max-w-lg text-[13px] leading-relaxed text-ink-2">
              The provider is processing the order. This usually takes less than a minute. Keep
              this page open or come back from the history page.
            </p>
          </div>
        )}

        {status === "flagged_for_review" && (
          <div className="space-y-5 p-6">
            <div className="flex items-start gap-2.5">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-gold/10">
                <AlertTriangle className="h-4 w-4 text-gold-deep" />
              </span>
              <div>
                <p className="text-lg text-ink">Order in review</p>
                <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                  This order needs a manual check before delivery. Support will follow up by
                  email. Keep the order ID and transaction ID handy.
                </p>
              </div>
            </div>
            <TransactionId txid={currentSnapshot?.txid} />
            <div className="flex flex-wrap gap-2 border-t border-line pt-4">
              <Button asChild>
                <Link href="/support">Contact support</Link>
              </Button>
              <Button variant="secondary" onClick={() => router.push("/dashboard")}>
                Back to overview
              </Button>
            </div>
          </div>
        )}

        {status === "completed" && (() => {
          const info = getCompletionInfo(
            currentSnapshot?.utility_type ?? "",
            currentSnapshot?.fulfilment_kind ?? ""
          )
          const completionToken = info.showsToken
            ? latestEvent?.event === "completed"
              ? latestEvent.delivery_token ?? recoveredToken
              : recoveredToken
            : null
          return (
            <div className="space-y-5 p-6">
              <div className="flex items-start gap-2.5">
                <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-green/10">
                  <Check className="h-4 w-4 text-green" />
                </span>
                <div>
                  <p className="text-lg text-ink">{info.title}</p>
                  <p className="mt-1 text-[13px] leading-relaxed text-ink-2">{info.description}</p>
                </div>
              </div>

              {completionToken && (
                <div className="rounded-md border border-line bg-paper px-4 py-4">
                  <p className="label-xs text-muted">{info.tokenLabel}</p>
                  <p className="num mt-2 select-all break-all text-2xl tracking-wide text-ink">
                    {completionToken}
                  </p>
                  <CopyField value={completionToken} className="mt-3" />
                </div>
              )}

              {currentSnapshot?.receipt_url && (
                <div className="rounded-md border border-line bg-paper px-4 py-3">
                  <p className="label-xs text-muted">Payment receipt</p>
                  <a
                    href={currentSnapshot.receipt_url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="mt-1 inline-flex items-center gap-1.5 text-[13px] text-gold-deep underline-offset-4 hover:underline"
                  >
                    View the receipt
                    <ExternalLink className="h-3.5 w-3.5" />
                  </a>
                </div>
              )}

              <div className="flex flex-wrap gap-2 border-t border-line pt-4">
                <Button onClick={() => router.push("/dashboard")}>Back to overview</Button>
                <Button
                  variant="secondary"
                  onClick={() => {
                    clearActiveOrder()
                    router.push("/pay")
                  }}
                >
                  Pay another bill
                </Button>
                <Button asChild variant="ghost">
                  <Link href="/support">Get help</Link>
                </Button>
              </div>
            </div>
          )
        })()}

        {status === "expired" && (
          <div className="space-y-5 p-6">
            <div className="flex items-start gap-2.5">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-paper-3">
                <TimerOff className="h-4 w-4 text-muted" />
              </span>
              <div>
                <p className="text-lg text-ink">Order expired</p>
                <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                  No payment arrived before the quote expired. Create a new order for a fresh rate
                  and a new deposit address.
                </p>
              </div>
            </div>
            <div className="flex flex-wrap gap-2 border-t border-line pt-4">
              <Button
                onClick={() => {
                  clearActiveOrder()
                  router.push("/pay")
                }}
              >
                Create a new order
              </Button>
              <Button variant="secondary" onClick={() => router.push("/dashboard")}>
                Back to overview
              </Button>
            </div>
          </div>
        )}

        {(status === "failed" || status === "cancelled") && (
          <div className="space-y-5 p-6">
            <div className="flex items-start gap-2.5">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-rust/10">
                <X className="h-4 w-4 text-rust" />
              </span>
              <div>
                <p className="text-lg text-ink">
                  {status === "cancelled" ? "Order cancelled" : "Order failed"}
                </p>
                <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                  {status === "cancelled"
                    ? "This order was cancelled. Nothing was sent to the utility."
                    : "The utility could not be delivered. If ZEC left your wallet, contact support with the order ID and transaction ID below."}
                </p>
              </div>
            </div>
            <TransactionId txid={currentSnapshot?.txid} />
            <div className="flex flex-wrap gap-2 border-t border-line pt-4">
              <Button asChild>
                <Link href="/support">Contact support</Link>
              </Button>
              <Button
                variant="secondary"
                onClick={() => {
                  clearActiveOrder()
                  router.push("/pay")
                }}
              >
                Try another order
              </Button>
            </div>
          </div>
        )}

        {status === "reversed" && (
          <div className="space-y-5 p-6">
            <div className="flex items-start gap-2.5">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-rust/10">
                <RotateCcw className="h-4 w-4 text-rust" />
              </span>
              <div>
                <p className="text-lg text-ink">Payment reversed</p>
                <p className="mt-1 max-w-lg text-[13px] leading-relaxed text-ink-2">
                  The provider reversed this order after it was delivered. The utility is no longer
                  active. To request a refund, contact support with the order ID, the transaction ID
                  below, and the Zcash address where you want the refund sent.
                </p>
              </div>
            </div>
            <TransactionId txid={currentSnapshot?.txid} />
            <div className="flex flex-wrap gap-2 border-t border-line pt-4">
              <Button asChild>
                <Link href="/support">Contact support</Link>
              </Button>
              <Button
                variant="secondary"
                onClick={() => {
                  clearActiveOrder()
                  router.push("/pay")
                }}
              >
                Try another order
              </Button>
            </div>
          </div>
        )}
      </div>

      <p className="px-1 text-[11px] leading-relaxed text-muted">
        Keep this page open while the payment confirms. The status updates over a live connection.
        Support can trace any order by its ID.
      </p>
    </div>
  )
}
