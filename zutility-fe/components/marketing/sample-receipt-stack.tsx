"use client"

import * as React from "react"
import { Badge } from "@/components/ui/badge"
import { BrandTile } from "@/components/marketing/brand-tile"
import { cn } from "@/lib/utils"
import { SAMPLE_ORDERS, sampleAmounts, type SampleOrder } from "@/lib/sample-orders"
import { useCurrency } from "@/lib/hooks/useCurrency"
import type { DisplayText } from "@/lib/money"
import type { RateResponse } from "@/lib/types"

const STACK_DEPTH = 3
const FLIP_MS = 620

function ReceiptCard({
  sample,
  amount,
  stacked,
}: {
  sample: SampleOrder
  amount: DisplayText
  stacked: boolean
}) {
  return (
    <div
      className={cn(
        "rounded-lg border",
        stacked
          ? "border-line-strong bg-paper-3 shadow-[0_1px_0_0_var(--color-line)]"
          : "border-line bg-cream shadow-[0_24px_60px_-34px_rgba(20,19,15,0.6)]"
      )}
    >
      <div className="flex items-center justify-between border-b border-line px-5 py-3">
        <p className="label-xs text-muted">Order {sample.id}</p>
        <Badge variant="warning">Awaiting payment</Badge>
      </div>

      <div className="space-y-5 p-5">
        <div className="flex items-start gap-3">
          <BrandTile id={sample.brand} />
          <div className="min-w-0">
            <p className="truncate text-sm font-medium text-ink">{sample.utility}</p>
            <p className="num truncate text-[13px] text-muted">{sample.detail}</p>
          </div>
          <p className="num ml-auto shrink-0 text-lg text-ink">
            {amount.text}
            {amount.marker ? (
              <span className="ml-1 text-[11px] text-muted">{amount.marker}</span>
            ) : null}
          </p>
        </div>

        <div className="rounded-md border border-line bg-paper px-4 py-3">
          <p className="label-xs text-muted">Send exactly</p>
          <p className="num mt-1 text-2xl text-ink">{sample.zec} ZEC</p>
          <p className="mt-1 text-[12px] text-muted">Address generated per order</p>
        </div>

        <dl className="space-y-2 text-[13px]">
          <div className="flex items-center justify-between">
            <dt className="text-muted">Network fee</dt>
            <dd className="text-ink">Paid by sender</dd>
          </div>
          <div className="flex items-center justify-between">
            <dt className="text-muted">Settlement</dt>
            <dd className="text-ink">About a minute</dd>
          </div>
          <div className="flex items-center justify-between">
            <dt className="text-muted">Expires in</dt>
            <dd className="num text-ink">29:59</dd>
          </div>
        </dl>
      </div>

      <div className="border-t border-line px-5 py-3">
        <p className="text-[12px] leading-relaxed text-muted">
          We credit the order when a payment reaches this address. Nothing is credited from a
          wallet scan.
        </p>
      </div>
    </div>
  )
}

export function SampleReceiptStack({ rates }: { rates: RateResponse | null }) {
  const currency = useCurrency()
  const amounts = sampleAmounts(currency, rates)
  const [active, setActive] = React.useState(0)
  const [flipping, setFlipping] = React.useState(false)
  const [paused, setPaused] = React.useState(false)

  React.useEffect(() => {
    if (paused) return
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return

    let flipTimer: number | undefined
    const timer = window.setInterval(() => {
      setFlipping(true)
      flipTimer = window.setTimeout(() => {
        setActive((value) => (value + 1) % SAMPLE_ORDERS.length)
        setFlipping(false)
      }, FLIP_MS)
    }, 4200)

    return () => {
      window.clearInterval(timer)
      if (flipTimer) window.clearTimeout(flipTimer)
    }
  }, [paused])

  return (
    <div className="w-full max-w-md">
      <div
        className="relative h-[474px]"
        style={{ perspective: "1600px" }}
        onMouseEnter={() => setPaused(true)}
        onMouseLeave={() => setPaused(false)}
        onFocusCapture={() => setPaused(true)}
        onBlurCapture={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setPaused(false)
        }}
        onTouchStart={() => setPaused(true)}
        onTouchEnd={() => setPaused(false)}
      >
        {SAMPLE_ORDERS.map((sample, index) => {
          const offset = (index - active + SAMPLE_ORDERS.length) % SAMPLE_ORDERS.length
          const depth = Math.min(offset, STACK_DEPTH)
          const isFront = offset === 0
          const isNext = offset === 1

          const restTransform = `translateY(${depth * 22}px) scale(${1 - depth * 0.045})`
          const transform = isFront && flipping
            ? "rotateY(-108deg)"
            : isNext && flipping
              ? "translateY(0px) scale(1)"
              : restTransform

          return (
            <div
              key={sample.id}
              aria-hidden={!isFront}
              className="absolute inset-x-0 top-0 will-change-transform"
              style={{
                zIndex: SAMPLE_ORDERS.length - offset,
                opacity: offset > STACK_DEPTH ? 0 : 1,
                transform,
                transformOrigin: isFront ? "left center" : "center top",
                backfaceVisibility: "hidden",
                transition: `transform ${FLIP_MS}ms cubic-bezier(0.22, 1, 0.36, 1)`,
                pointerEvents: isFront ? "auto" : "none",
              }}
            >
              <ReceiptCard sample={sample} amount={amounts[sample.id]} stacked={!isFront} />
            </div>
          )
        })}
      </div>

      <div className="mt-3 flex items-center justify-end gap-4 px-1">
        <div className="flex items-center">
          {SAMPLE_ORDERS.map((sample, index) => (
            <button
              key={sample.id}
              type="button"
              onClick={() => setActive(index)}
              aria-label={`Show ${sample.utility}`}
              aria-current={index === active}
              className="flex h-11 w-11 items-center justify-center rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-gold-deep"
            >
              <span
                className={cn(
                  "block h-1.5 rounded-full transition-all duration-300",
                  index === active ? "w-5 bg-gold-deep" : "w-1.5 bg-line-strong hover:bg-muted"
                )}
              />
            </button>
          ))}
        </div>
      </div>
    </div>
  )
}
