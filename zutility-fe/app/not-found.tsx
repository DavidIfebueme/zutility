import Link from "next/link"
import { AlertTriangle } from "lucide-react"

export default function NotFound() {
  return (
    <div className="flex min-h-screen flex-col items-center justify-center bg-paper px-6 text-center">
      <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
      <h1 className="mt-4 text-2xl text-ink">Page not found</h1>
      <p className="mt-2 max-w-sm text-[13px] text-muted">
        That address does not exist. Return home or open your order history.
      </p>
      <div className="mt-6 flex gap-3">
        <Link href="/" className="rounded-lg bg-ink px-4 py-2 text-sm text-cream">
          Home
        </Link>
        <Link href="/history" className="rounded-lg border border-line px-4 py-2 text-sm text-ink">
          Order history
        </Link>
      </div>
    </div>
  )
}
