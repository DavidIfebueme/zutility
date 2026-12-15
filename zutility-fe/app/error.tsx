"use client"

import { useEffect } from "react"
import Link from "next/link"
import { AlertTriangle } from "lucide-react"

export default function Error({
  error,
  reset,
}: {
  error: Error & { digest?: string }
  reset: () => void
}) {
  useEffect(() => {
    console.error(error)
  }, [error])

  return (
    <div className="flex min-h-screen flex-col items-center justify-center bg-paper px-6 text-center">
      <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
      <h1 className="mt-4 text-2xl text-ink">Something went wrong</h1>
      <p className="mt-2 max-w-sm text-[13px] text-muted">
        Try again, or return to the home page.
      </p>
      <div className="mt-6 flex gap-3">
        <button
          type="button"
          onClick={reset}
          className="rounded-lg bg-ink px-4 py-2 text-sm text-cream"
        >
          Try again
        </button>
        <Link href="/" className="rounded-lg border border-line px-4 py-2 text-sm text-ink">
          Home
        </Link>
      </div>
    </div>
  )
}
