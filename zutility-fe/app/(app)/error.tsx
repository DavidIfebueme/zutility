"use client"

import { useEffect } from "react"
import Link from "next/link"
import { AlertTriangle } from "lucide-react"
import { Button } from "@/components/ui/button"

export default function AppError({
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
    <div className="flex flex-col items-center py-24 text-center">
      <AlertTriangle className="h-6 w-6 text-rust" strokeWidth={1.6} />
      <h2 className="mt-4 text-2xl text-ink">This page did not load</h2>
      <p className="mt-2 max-w-sm text-[13px] text-muted">
        Try again. If it keeps failing, your orders and payments are still safe.
      </p>
      <div className="mt-6 flex gap-2">
        <Button onClick={reset}>Try again</Button>
        <Button asChild variant="ghost">
          <Link href="/dashboard">Back to overview</Link>
        </Button>
      </div>
    </div>
  )
}
