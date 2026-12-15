"use client"

import * as React from "react"
import { cn } from "@/lib/utils"

interface CountdownTimerProps extends React.HTMLAttributes<HTMLSpanElement> {
  expiresAt: string
  onExpire?: () => void
}

export function CountdownTimer({ expiresAt, onExpire, className, ...props }: CountdownTimerProps) {
  const [timeLeft, setTimeLeft] = React.useState<number | null>(null)
  const [isExpired, setIsExpired] = React.useState(false)
  const onExpireRef = React.useRef(onExpire)

  React.useEffect(() => {
    onExpireRef.current = onExpire
  }, [onExpire])

  React.useEffect(() => {
    const target = new Date(expiresAt).getTime()

    const update = () => {
      const difference = target - Date.now()
      if (difference <= 0) {
        setTimeLeft(0)
        setIsExpired(true)
      } else {
        setTimeLeft(difference)
      }
    }

    update()
    const interval = setInterval(update, 1000)
    return () => clearInterval(interval)
  }, [expiresAt])

  React.useEffect(() => {
    if (isExpired) onExpireRef.current?.()
  }, [isExpired])

  const minutes = timeLeft === null ? 0 : Math.floor((timeLeft % (1000 * 60 * 60)) / (1000 * 60))
  const seconds = timeLeft === null ? 0 : Math.floor((timeLeft % (1000 * 60)) / 1000)
  const isLow = timeLeft !== null && timeLeft > 0 && timeLeft <= 120000

  return (
    <span
      className={cn("num text-[13px]", isLow ? "text-rust" : "text-ink", className)}
      {...props}
    >
      {timeLeft === null
        ? "--:--"
        : isExpired
          ? "00:00"
          : `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`}
    </span>
  )
}
