"use client"

import * as React from "react"
import Link from "next/link"
import { useRouter, useSearchParams } from "next/navigation"
import { Suspense } from "react"
import { Loader2, MailCheck } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { AuthShell } from "@/components/auth/auth-shell"
import { useAuthStore } from "@/store/auth"
import { apiGet, apiPost, apiPostRaw } from "@/lib/api"
import { focusField } from "@/lib/focus"
import { isValidEmail } from "@/lib/validation"
import { toast } from "sonner"

function safeDestination(value: string | null): string {
  if (!value || !value.startsWith("/") || value.startsWith("//") || value.startsWith("/\\")) {
    return "/dashboard"
  }
  return value
}

function VerifyContent() {
  const router = useRouter()
  const searchParams = useSearchParams()
  const { setUser } = useAuthStore()
  const queryEmail = searchParams.get("email") || ""
  const tokenParam = searchParams.get("token")
  const nextParam = searchParams.get("next")
  const [emailFallback, setEmailFallback] = React.useState("")
  const [emailInput, setEmailInput] = React.useState("")
  const [emailError, setEmailError] = React.useState<string | undefined>()
  const email = queryEmail || emailFallback
  const [cooldown, setCooldown] = React.useState(60)
  const [isResending, setIsResending] = React.useState(false)
  const [isVerifying, setIsVerifying] = React.useState(Boolean(tokenParam))
  const [verified, setVerified] = React.useState(false)

  React.useEffect(() => {
    if (cooldown <= 0) return
    const timer = setTimeout(() => setCooldown(cooldown - 1), 1000)
    return () => clearTimeout(timer)
  }, [cooldown])

  React.useEffect(() => {
    if (!tokenParam) return
    apiPostRaw("/api/v1/auth/verify-email", { token: tokenParam })
      .then(async (res) => {
        if (res.ok) {
          const result = await res.json()
          setUser(result)
          setVerified(true)
          toast.success("Email verified")
          setTimeout(() => router.push(safeDestination(nextParam)), 1500)
        } else {
          toast.error("This link is invalid or has expired")
        }
      })
      .catch(() => toast.error("Verification failed"))
      .finally(() => setIsVerifying(false))
  }, [tokenParam, nextParam, router, setUser])

  React.useEffect(() => {
    if (!email || tokenParam) return
    let active = true
    const poll = setInterval(async () => {
      const result = await apiGet<{ email_verified: boolean }>("/api/v1/auth/me").catch(() => null)
      if (result?.email_verified && active) {
        clearInterval(poll)
        setVerified(true)
        toast.success("Email verified")
        setTimeout(() => router.push(safeDestination(nextParam)), 1500)
      }
    }, 5000)
    return () => {
      active = false
      clearInterval(poll)
    }
  }, [email, tokenParam, nextParam, router])

  const sendResend = async (target: string) => {
    if (cooldown > 0) return
    if (!isValidEmail(target)) {
      setEmailError("Enter a valid email address")
      focusField("verify-email")
      return
    }
    setEmailError(undefined)
    setIsResending(true)
    try {
      await apiPost("/api/v1/auth/resend-verification", { email: target })
      toast.success("Verification email sent")
      setCooldown(60)
    } catch {
      toast.error("Could not resend the email")
    } finally {
      setIsResending(false)
    }
  }

  const handleResend = async (event: React.FormEvent) => {
    event.preventDefault()
    const target = (queryEmail || emailFallback || emailInput).trim()
    if (!isValidEmail(target)) {
      setEmailError("Enter a valid email address")
      focusField("verify-email")
      return
    }
    if (!email) setEmailFallback(target)
    await sendResend(target)
  }

  const loginHref = nextParam
    ? `/login?next=${encodeURIComponent(safeDestination(nextParam))}`
    : "/login"

  return (
    <AuthShell
      title={verified ? "Email verified" : "Check your email"}
      subtitle={
        verified
          ? "Opening your dashboard."
          : email
            ? `We sent a verification link to ${email}. Open it to finish setting up the account.`
            : "Open the verification link we sent, or enter the email on the account to send it again."
      }
    >
      <div className="flex items-center gap-3 rounded-lg border border-line bg-paper px-4 py-3">
        <span className="flex h-9 w-9 items-center justify-center rounded-md bg-gold/20 text-gold-deep">
          {verified ? (
            <MailCheck className="h-4 w-4" />
          ) : (
            <Loader2 className="h-4 w-4 animate-spin" />
          )}
        </span>
        <p className="text-[13px] text-ink-2" role="status" aria-live="polite">
          {verified
            ? "Redirecting now."
            : isVerifying
              ? "Checking the link."
              : "Waiting for the link to be opened."}
        </p>
      </div>

      {!verified && !email && !tokenParam && (
        <form onSubmit={handleResend} className="mt-5 space-y-4 border-t border-line pt-5" noValidate>
          <div className="space-y-1.5">
            <label htmlFor="verify-email" className="block text-[13px] font-medium text-ink">
              Email on the account
            </label>
            <Input
              id="verify-email"
              value={emailInput}
              onChange={(event) => {
                setEmailInput(event.target.value)
                if (emailError) setEmailError(undefined)
              }}
              type="email"
              autoComplete="email"
              placeholder="you@example.com"
              error={emailError}
            />
          </div>
          <Button type="submit" className="w-full" loading={isResending}>
            Send verification email
          </Button>
        </form>
      )}

      {!verified && email && (
        <div className="mt-5 border-t border-line pt-5">
          <p className="text-[13px] text-muted">Nothing arrived?</p>
          <Button
            variant="secondary"
            onClick={handleResend}
            disabled={cooldown > 0 || isResending}
            loading={isResending}
            className="mt-2 w-full"
          >
            {cooldown > 0 ? `Resend in ${cooldown}s` : "Resend the email"}
          </Button>
        </div>
      )}

      <p className="mt-5 text-center text-[12px] text-muted">
        Already verified?{" "}
        <Link href={loginHref} className="text-gold-deep u-link">
          Sign in
        </Link>
      </p>
    </AuthShell>
  )
}

export default function VerifyPage() {
  return (
    <Suspense
      fallback={
        <div className="flex min-h-screen items-center justify-center bg-paper text-muted">
          Loading
        </div>
      }
    >
      <VerifyContent />
    </Suspense>
  )
}
