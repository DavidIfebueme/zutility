"use client"

import * as React from "react"
import { useRouter } from "next/navigation"
import { Eye, EyeOff } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { AuthFooterLink, AuthShell } from "@/components/auth/auth-shell"
import { apiPostRaw } from "@/lib/api"
import { detectCurrency, readCurrencyCookie } from "@/lib/currency"
import { useShake } from "@/lib/hooks/useShake"
import { focusField } from "@/lib/focus"
import { isValidEmail } from "@/lib/validation"
import { toast } from "sonner"

interface SignupErrors {
  email?: string
  displayName?: string
  password?: string
  confirmPassword?: string
}

export default function SignupPage() {
  const router = useRouter()
  const [email, setEmail] = React.useState("")
  const [displayName, setDisplayName] = React.useState("")
  const [password, setPassword] = React.useState("")
  const [confirmPassword, setConfirmPassword] = React.useState("")
  const [errors, setErrors] = React.useState<SignupErrors>({})
  const [isLoading, setIsLoading] = React.useState(false)
  const [showPassword, setShowPassword] = React.useState(false)
  const { shaking, shake } = useShake()

  const clearError = (field: keyof SignupErrors) => {
    if (errors[field]) setErrors((current) => ({ ...current, [field]: undefined }))
  }

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault()
    const nextErrors: SignupErrors = {}
    if (!isValidEmail(email.trim())) nextErrors.email = "Enter a valid email address"
    if (!displayName.trim()) nextErrors.displayName = "Enter a display name"
    if (password.length < 8) nextErrors.password = "Use at least 8 characters"
    if (!confirmPassword) {
      nextErrors.confirmPassword = "Confirm your password"
    } else if (password !== confirmPassword) {
      nextErrors.confirmPassword = "Passwords do not match"
    }
    setErrors(nextErrors)
    if (Object.keys(nextErrors).length > 0) {
      shake()
      focusField(
        nextErrors.email
          ? "email"
          : nextErrors.displayName
            ? "display_name"
            : nextErrors.password
              ? "password"
              : "confirm_password"
      )
      return
    }

    setIsLoading(true)
    try {
      const res = await apiPostRaw("/api/v1/auth/register", {
        email: email.trim(),
        password,
        display_name: displayName.trim(),
        preferred_currency: readCurrencyCookie() ?? detectCurrency(),
      })
      if (res.ok) {
        toast.success("Account created. Check your email for the code.")
        const params = new URLSearchParams({ email: email.trim() })
        const snapshot = new URLSearchParams(window.location.search).get("next")
        if (
          snapshot &&
          snapshot.startsWith("/") &&
          !snapshot.startsWith("//") &&
          !snapshot.startsWith("/\\")
        ) {
          params.set("next", snapshot)
        }
        router.push(`/verify?${params.toString()}`)
      } else {
        const result = await res.json().catch(() => ({ error: "Registration failed" }))
        shake()
        toast.error(result.error || "Could not create the account")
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
      title="Create an account"
      subtitle="Keep your orders and receipts in one place. It takes an email and a password, no documents."
      footer={<AuthFooterLink prompt="Already have an account?" href="/login" label="Sign in" />}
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
              clearError("email")
            }}
            type="email"
            autoComplete="email"
            placeholder="you@example.com"
            error={errors.email}
          />
        </div>

        <div className="space-y-1.5">
          <label htmlFor="display_name" className="block text-[13px] font-medium text-ink">
            Display name
          </label>
          <Input
            id="display_name"
            value={displayName}
            onChange={(event) => {
              setDisplayName(event.target.value)
              clearError("displayName")
            }}
            type="text"
            autoComplete="name"
            placeholder="How we address you"
            error={errors.displayName}
          />
        </div>

        <div className="space-y-1.5">
          <label htmlFor="password" className="block text-[13px] font-medium text-ink">
            Password
          </label>
          <Input
            id="password"
            value={password}
            onChange={(event) => {
              setPassword(event.target.value)
              clearError("password")
            }}
            type={showPassword ? "text" : "password"}
            autoComplete="new-password"
            placeholder="At least 8 characters"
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

        <div className="space-y-1.5">
          <label htmlFor="confirm_password" className="block text-[13px] font-medium text-ink">
            Confirm password
          </label>
          <Input
            id="confirm_password"
            value={confirmPassword}
            onChange={(event) => {
              setConfirmPassword(event.target.value)
              clearError("confirmPassword")
            }}
            type={showPassword ? "text" : "password"}
            autoComplete="new-password"
            placeholder="Repeat the password"
            error={errors.confirmPassword}
          />
        </div>

        <Button type="submit" className="mt-2 w-full" size="lg" loading={isLoading}>
          Create account
        </Button>
      </form>
    </AuthShell>
  )
}
