import Link from "next/link"
import { Clock3 } from "lucide-react"
import { Button } from "@/components/ui/button"
import {
  PAYMENTS_PAUSED,
  PAYMENTS_PAUSED_MESSAGE,
  PAYMENTS_PAUSED_TITLE,
} from "@/lib/maintenance"

export function PaymentPausedBanner() {
  if (!PAYMENTS_PAUSED) return null

  return (
    <div
      role="status"
      aria-live="polite"
      className="border-b border-line bg-cream px-4 py-2 text-center text-[12px] leading-relaxed text-ink-2"
    >
      <span className="font-medium text-ink">Zcash payments are paused briefly.</span>{" "}
      We are finishing an update for the latest Zcash network upgrade. Browsing, rates, sign-in,
      and order history are still available.
    </div>
  )
}

export function PaymentPausedNotice({ detail }: { detail?: string }) {
  return (
    <section
      role="status"
      aria-live="polite"
      className="flex flex-col items-center rounded-lg border border-line bg-cream px-6 py-12 text-center"
    >
      <span className="flex h-12 w-12 items-center justify-center rounded-full bg-paper-2 text-gold-deep">
        <Clock3 className="h-5 w-5" strokeWidth={1.7} />
      </span>
      <p className="label-xs mt-5 text-muted">Service update</p>
      <h1 className="mt-2 max-w-lg text-2xl text-ink sm:text-3xl">{PAYMENTS_PAUSED_TITLE}</h1>
      <p className="mt-3 max-w-lg text-[14px] leading-relaxed text-ink-2">
        {PAYMENTS_PAUSED_MESSAGE}
      </p>
      {detail ? (
        <p className="mt-4 max-w-lg rounded-md border border-line bg-paper px-4 py-3 text-[13px] leading-relaxed text-ink-2">
          {detail}
        </p>
      ) : null}
      <div className="mt-6 flex flex-wrap justify-center gap-2">
        <Button asChild>
          <Link href="/dashboard">Go to dashboard</Link>
        </Button>
        <Button asChild variant="secondary">
          <Link href="/support">Contact support</Link>
        </Button>
      </div>
    </section>
  )
}
