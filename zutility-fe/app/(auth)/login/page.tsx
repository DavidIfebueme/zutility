"use client"

import * as React from "react"
import Link from "next/link"
import { useRouter } from "next/navigation"
import { Eye, EyeOff } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { AuthFooterLink, AuthShell } from "@/components/auth/auth-shell"
import { useAuthStore, type AuthUser } from "@/store/auth"
import { apiPostRaw, getApiBaseUrl, markSessionFresh } from "@/lib/api"
import { persistDisplayCurrency } from "@/lib/currency"
import { useShake } from "@/lib/hooks/useShake"
import { focusField } from "@/lib/focus"
import { isValidEmail } from "@/lib/validation"
import { toast } from "sonner"

interface LoginErrors {
  email?: string
  password?: string
}

export default function LoginPage() {
  const router = useRouter()
  const { setUser } = useAuthStore()
  const [email, setEmail] = React.useState("")
  const [password, setPassword] = React.useState("")
  const [errors, setErrors] = React.useState<LoginErrors>({})
  const [isLoading, setIsLoading] = React.useState(false)
  const [showPassword, setShowPassword] = React.useState(false)
  const { shaking, shake } = useShake()

  React.useEffect(() => {
    const next = new URLSearchParams(window.location.search).get("next")
    if (!next || !next.startsWith("/") || next.startsWith("//") || next.startsWith("/\\")) {
      return
    }

    let active = true
    const restore = async () => {
      try {
        const refreshed = await fetch(`${getApiBaseUrl()}/api/v1/auth/refresh`, {
          method: "POST",
          credentials: "include",
          headers: { "content-type": "application/json" },
        })
        if (!refreshed.ok) return

        const me = await fetch(`${getApiBaseUrl()}/api/v1/auth/me`, {
          credentials: "include",
          cache: "no-store",
        })
        if (!me.ok) return

        const account = (await me.json()) as AuthUser
        if (!active) return
        setUser(account)
        if (account.preferred_currency) persistDisplayCurrency(account.preferred_currency)
        router.replace(next)
      } catch {}
    }

    void restore()
    return () => {
      active = false
    }
  }, [router, setUser])

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault()
    const nextErrors: LoginErrors = {}
    if (!isValidEmail(email.trim())) nextErrors.email = "Enter a valid email address"
    if (!password) nextErrors.password = "Enter your password"
    setErrors(nextErrors)
    if (nextErrors.email || nextErrors.password) {
      shake()
      focusField(nextErrors.email ? "email" : "password")
      return
    }

    setIsLoading(true)
    try {
      const res = await apiPostRaw("/api/v1/auth/login", {
        email: email.trim(),
        password,
      })
      if (res.ok) {
        const result = await res.json()
        if (!/(^|;\s)csrf_token=/.test(document.cookie)) {
          toast.error("Your browser blocked the session cookie. Enable cookies for this site and try again.")
          return
        }
        setUser(result)
        if (result.preferred_currency) persistDisplayCurrency(result.preferred_currency)
        markSessionFresh()
        toast.success("Signed in")
        const next = new URLSearchParams(window.location.search).get("next")
        const destination =
          next && next.startsWith("/") && !next.startsWith("//") && !next.startsWith("/\\")
            ? next
            : "/dashboard"
        router.replace(destination)
      } else if (res.status === 403) {
        const result = await res.json()
        if (result.error === "email_not_verified") {
          toast.error("Verify your email before signing in")
          router.push(`/verify?email=${encodeURIComponent(email.trim())}`)
        } else {
          toast.error(result.error || "Access denied")
        }
      } else {
        const result = await res.json().catch(() => ({ error: "Login failed" }))
        shake()
        toast.error(result.error || "Email or password is wrong")
      }
    } catch {
      shake()
      toast.error("Could not reach the server")
    } finally {
      setIsLoading(false)
    }
  }

  return (
    <AuthShell
      title="Sign in"
      subtitle="Your orders, addresses, and receipts in one place."
      footer={<AuthFooterLink prompt="No account yet?" href="/signup" label="Create one" />}
      shake={shaking}
    >
      <form onSubmit={handleSubmit} className="space-y-4" noValidate>
        <div className="space-y-1.5">
          <label htmlFor="email" className="block text-[13px] font-medium text-ink">
            Email
          </label>
          <Input
            id="email"
            value={email}
            onChange={(event) => {
              setEmail(event.target.value)
              if (errors.email) setErrors((current) => ({ ...current, email: undefined }))
            }}
            type="email"
            autoComplete="email"
            placeholder="you@example.com"
            error={errors.email}
          />
        </div>

        <div className="space-y-1.5">
          <div className="flex items-baseline justify-between">
            <label htmlFor="password" className="block text-[13px] font-medium text-ink">
              Password
            </label>
            <Link
              href="/forgot-password"
              className="text-[12px] text-muted transition-colors hover:text-ink"
            >
              Forgot password
            </Link>
          </div>
          <Input
            id="password"
            value={password}
            onChange={(event) => {
              setPassword(event.target.value)
              if (errors.password) setErrors((current) => ({ ...current, password: undefined }))
            }}
            type={showPassword ? "text" : "password"}
            autoComplete="current-password"
            placeholder="Your password"
            error={errors.password}
            rightElement={
              <button
                type="button"
                onClick={() => setShowPassword((value) => !value)}
                className="flex h-11 w-11 items-center justify-center rounded-md text-muted transition-colors hover:text-ink"
                aria-label={showPassword ? "Hide password" : "Show password"}
              >
                {showPassword ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
              </button>
            }
          />
        </div>

        <Button type="submit" className="mt-2 w-full" size="lg" loading={isLoading}>
          Sign in
        </Button>
      </form>
    </AuthShell>
  )
}
