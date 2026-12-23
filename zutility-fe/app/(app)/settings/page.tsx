"use client"

import * as React from "react"
import { useRouter } from "next/navigation"
import { useForm, type FieldErrors } from "react-hook-form"
import { zodResolver } from "@hookform/resolvers/zod"
import * as z from "zod"
import { Check, Copy, Globe, KeyRound, Loader2, Lock, Sparkles, TriangleAlert, User } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Badge } from "@/components/ui/badge"
import { useAuthStore } from "@/store/auth"
import { apiDelete, apiGet, apiPost, getApiBaseUrl } from "@/lib/api"
import type { CreateInferenceKeyResponse, InferenceAccountResponse } from "@/lib/types"
import { CURRENCIES, persistDisplayCurrency, type CurrencyCode } from "@/lib/currency"
import { ThemePicker } from "@/components/theme-provider"
import { cn } from "@/lib/utils"
import { focusField } from "@/lib/focus"
import { toast } from "sonner"

const profileSchema = z.object({
  display_name: z
    .string()
    .min(1, "Display name cannot be empty")
    .max(100, "Display name must be 100 characters or less"),
})

type ProfileFormValues = z.infer<typeof profileSchema>

interface AccountResponse {
  id: string
  email: string
  display_name: string | null
  email_verified: boolean
  preferred_currency: CurrencyCode
}

const changePasswordSchema = z
  .object({
    current_password: z.string().min(1, "Current password is required"),
    new_password: z.string().min(8, "New password must be at least 8 characters"),
    confirm_password: z.string().min(1, "Please confirm your new password"),
  })
  .refine((data) => data.new_password === data.confirm_password, {
    message: "Passwords do not match",
    path: ["confirm_password"],
  })

type ChangePasswordFormValues = z.infer<typeof changePasswordSchema>

const deleteAccountSchema = z.object({
  password: z.string().min(1, "Password is required"),
})

type DeleteAccountFormValues = z.infer<typeof deleteAccountSchema>

const SECTIONS = [
  { id: "profile", label: "Profile", icon: User },
  { id: "security", label: "Security", icon: Lock },
  { id: "preferences", label: "Preferences", icon: Globe },
  { id: "ai", label: "AI access", icon: Sparkles },
  { id: "danger", label: "Danger zone", icon: TriangleAlert },
] as const

type SectionId = (typeof SECTIONS)[number]["id"]

const CURRENCY_CODES = Object.keys(CURRENCIES) as CurrencyCode[]

export default function SettingsPage() {
  const router = useRouter()
  const { user, setUser, logout } = useAuthStore()

  const [section, setSection] = React.useState<SectionId>("profile")
  const [profileLoading, setProfileLoading] = React.useState(false)
  const [passwordLoading, setPasswordLoading] = React.useState(false)
  const [deleteLoading, setDeleteLoading] = React.useState(false)
  const [deleteConfirmOpen, setDeleteConfirmOpen] = React.useState(false)
  const [resendLoading, setResendLoading] = React.useState(false)
  const [currencySaving, setCurrencySaving] = React.useState<CurrencyCode | null>(null)
  const [aiAccount, setAiAccount] = React.useState<InferenceAccountResponse | null>(null)
  const [aiLoading, setAiLoading] = React.useState(false)
  const [aiKeyLoading, setAiKeyLoading] = React.useState(false)
  const [aiLabel, setAiLabel] = React.useState("")
  const [aiNewKey, setAiNewKey] = React.useState<CreateInferenceKeyResponse | null>(null)

  const profileForm = useForm<ProfileFormValues>({
    resolver: zodResolver(profileSchema),
    defaultValues: {
      display_name: user?.display_name || "",
    },
  })

  const passwordForm = useForm<ChangePasswordFormValues>({
    resolver: zodResolver(changePasswordSchema),
    defaultValues: {
      current_password: "",
      new_password: "",
      confirm_password: "",
    },
  })

  const deleteForm = useForm<DeleteAccountFormValues>({
    resolver: zodResolver(deleteAccountSchema),
    defaultValues: { password: "" },
  })

  React.useEffect(() => {
    if (user) {
      profileForm.reset({ display_name: user.display_name || "" })
    }
  }, [user, profileForm])

  const loadAiAccount = React.useCallback(async () => {
    if (!user) return
    setAiLoading(true)
    try {
      setAiAccount(await apiGet<InferenceAccountResponse>("/api/v1/inference/account"))
    } catch {
      setAiAccount(null)
    } finally {
      setAiLoading(false)
    }
  }, [user])

  React.useEffect(() => {
    if (!user) return
    let cancelled = false
    apiGet<InferenceAccountResponse>("/api/v1/inference/account")
      .then((account) => {
        if (!cancelled) setAiAccount(account)
      })
      .catch(() => {
        if (!cancelled) setAiAccount(null)
      })
    return () => {
      cancelled = true
    }
  }, [user])

  const hasAiAccess =
    aiAccount !== null && (aiAccount.active_grants > 0 || aiAccount.keys.length > 0)
  const activeAiKey = aiAccount?.keys.find((key) => key.status === "active") ?? null

  const onCreateAiKey = async () => {
    setAiKeyLoading(true)
    try {
      const created = await apiPost<CreateInferenceKeyResponse>("/api/v1/inference/keys", {
        label: aiLabel.trim(),
      })
      setAiNewKey(created)
      setAiLabel("")
      await loadAiAccount()
      toast.success("API key created")
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Failed to create API key")
    } finally {
      setAiKeyLoading(false)
    }
  }

  const onRevokeAiKey = async (keyId: string) => {
    setAiKeyLoading(true)
    try {
      await apiDelete(`/api/v1/inference/keys/${keyId}`)
      setAiNewKey(null)
      await loadAiAccount()
      toast.success("API key revoked")
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Failed to revoke API key")
    } finally {
      setAiKeyLoading(false)
    }
  }

  const onCopyAiKey = async () => {
    if (!aiNewKey) return
    try {
      await navigator.clipboard.writeText(aiNewKey.key)
      toast.success("API key copied")
    } catch {
      toast.error("Could not copy the key")
    }
  }

  const focusProfileError = (errors: FieldErrors<ProfileFormValues>) => {
    if (errors.display_name) focusField("profile-display-name")
  }

  const focusPasswordError = (errors: FieldErrors<ChangePasswordFormValues>) => {
    focusField(
      errors.current_password
        ? "current-password"
        : errors.new_password
          ? "new-password"
          : "confirm-password"
    )
  }

  const focusDeleteError = (errors: FieldErrors<DeleteAccountFormValues>) => {
    if (errors.password) focusField("delete-password")
  }

  const onProfileSubmit = async (data: ProfileFormValues) => {
    setProfileLoading(true)
    try {
      const updated = await apiPost<AccountResponse>("/api/v1/auth/profile", {
        display_name: data.display_name.trim(),
      })
      setUser(updated)
      persistDisplayCurrency(updated.preferred_currency)
      profileForm.reset({ display_name: updated.display_name || "" })
      toast.success("Profile updated")
    } catch {
      toast.error("Failed to update profile")
    } finally {
      setProfileLoading(false)
    }
  }

  const onCurrencySelect = async (code: CurrencyCode) => {
    if (currencySaving || user?.preferred_currency === code) return
    setCurrencySaving(code)
    try {
      const updated = await apiPost<AccountResponse>("/api/v1/auth/profile", {
        preferred_currency: code,
      })
      setUser(updated)
      persistDisplayCurrency(updated.preferred_currency)
      toast.success(`Display currency set to ${CURRENCIES[code].name}`)
    } catch {
      toast.error("Failed to save the display currency")
    } finally {
      setCurrencySaving(null)
    }
  }

  const onPasswordSubmit = async (data: ChangePasswordFormValues) => {
    setPasswordLoading(true)
    try {
      await apiPost("/api/v1/auth/change-password", {
        current_password: data.current_password,
        new_password: data.new_password,
      })
      toast.success("Password changed. Please log in again.")
      if (!(await logout())) return
      router.push("/login")
    } catch (e: unknown) {
      const msg = e instanceof Error ? e.message : ""
      if (msg.includes("incorrect")) {
        toast.error("Current password is incorrect")
        passwordForm.setError("current_password", { message: "Incorrect password" })
      } else {
        toast.error("Failed to change password")
      }
    } finally {
      setPasswordLoading(false)
    }
  }

  const onDeleteSubmit = async (data: DeleteAccountFormValues) => {
    setDeleteLoading(true)
    try {
      await apiPost("/api/v1/auth/delete-account", {
        password: data.password,
      })
      toast.success("Account deleted")
      setDeleteConfirmOpen(false)
      await logout()
      router.push("/")
    } catch (e: unknown) {
      const msg = e instanceof Error ? e.message : ""
      if (msg.includes("incorrect")) {
        toast.error("Password is incorrect")
        deleteForm.setError("password", { message: "Incorrect password" })
      } else {
        toast.error("Failed to delete account")
      }
    } finally {
      setDeleteLoading(false)
    }
  }

  const onResendVerification = async () => {
    if (!user?.email) return
    setResendLoading(true)
    try {
      await apiPost("/api/v1/auth/resend-verification", { email: user.email })
      toast.success("Verification email sent")
    } catch {
      toast.error("Failed to send verification email")
    } finally {
      setResendLoading(false)
    }
  }

  if (!user) return null

  return (
    <div className="space-y-8">
      <header>
        <p className="label-xs text-muted">Account</p>
        <h1 className="mt-2 text-3xl text-ink">Settings</h1>
        <p className="mt-1.5 max-w-lg text-[14px] text-muted">
          Your name on receipts, the password you sign in with, and how the app looks.
        </p>
      </header>

      <div className="grid gap-7 lg:grid-cols-[176px_1fr] lg:gap-9">
        <nav
          aria-label="Settings sections"
          className="-mx-1 flex gap-1 overflow-x-auto px-1 pb-1 lg:mx-0 lg:flex-col lg:overflow-visible lg:px-0 lg:pb-0"
        >
          {SECTIONS.filter((item) => item.id !== "ai" || hasAiAccess).map((item) => {
            const isActive = section === item.id
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setSection(item.id)}
                aria-current={isActive ? "page" : undefined}
                className={cn(
                  "flex min-h-11 shrink-0 items-center gap-2.5 rounded-md border px-3 py-2 text-left text-[13px] transition-colors",
                  isActive
                    ? "border-line bg-selected text-ink"
                    : "border-transparent text-ink-2 hover:bg-cream/60 hover:text-ink"
                )}
              >
                <item.icon
                  className={cn("h-4 w-4 shrink-0", isActive ? "text-gold-deep" : "text-muted")}
                  strokeWidth={1.6}
                />
                <span className="truncate">{item.label}</span>
              </button>
            )
          })}
        </nav>

        <div className="min-w-0">
          {section === "profile" && (
            <section className="rounded-lg border border-line bg-cream">
              <div className="border-b border-line px-5 py-3">
                <h2 className="text-lg text-ink">Profile</h2>
                <p className="mt-0.5 text-[12px] text-muted">
                  The email on the account and the name shown on your receipts.
                </p>
              </div>
              <div className="p-5">
                <form
                  onSubmit={profileForm.handleSubmit(onProfileSubmit, focusProfileError)}
                  className="max-w-md space-y-5"
                >
                  <div>
                    <div className="flex items-center justify-between gap-3">
                      <label htmlFor="profile-email" className="text-[13px] font-medium text-ink-2">
                        Email
                      </label>
                      {user.email_verified ? (
                        <Badge variant="success">Verified</Badge>
                      ) : (
                        <Badge variant="warning">Unverified</Badge>
                      )}
                    </div>
                    <Input
                      id="profile-email"
                      value={user.email}
                      disabled
                      className="mt-1.5"
                    />
                    {!user.email_verified && (
                      <button
                        type="button"
                        onClick={onResendVerification}
                        disabled={resendLoading}
                        className="mt-2 text-[12px] text-gold-deep u-link disabled:opacity-50"
                      >
                        {resendLoading ? "Sending the email" : "Resend the verification email"}
                      </button>
                    )}
                  </div>

                  <div>
                    <label
                      htmlFor="profile-display-name"
                      className="text-[13px] font-medium text-ink-2"
                    >
                      Display name
                    </label>
                    <Input
                      id="profile-display-name"
                      {...profileForm.register("display_name")}
                      placeholder="Your name"
                      autoComplete="name"
                      className="mt-1.5"
                      error={profileForm.formState.errors.display_name?.message}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-3 border-t border-line pt-5">
                    <Button
                      type="submit"
                      loading={profileLoading}
                      disabled={!profileForm.formState.isDirty}
                    >
                      Save profile
                    </Button>
                    <p className="text-[12px] text-muted">
                      {profileForm.formState.isDirty ? "Unsaved changes" : "Saved"}
                    </p>
                  </div>
                </form>
              </div>
            </section>
          )}

          {section === "security" && (
            <section className="rounded-lg border border-line bg-cream">
              <div className="border-b border-line px-5 py-3">
                <h2 className="text-lg text-ink">Security</h2>
                <p className="mt-0.5 text-[12px] text-muted">
                  Change the password for this account.
                </p>
              </div>
              <div className="p-5">
                <form
                  onSubmit={passwordForm.handleSubmit(onPasswordSubmit, focusPasswordError)}
                  className="max-w-md space-y-5"
                >
                  <div>
                    <label
                      htmlFor="current-password"
                      className="text-[13px] font-medium text-ink-2"
                    >
                      Current password
                    </label>
                    <Input
                      id="current-password"
                      type="password"
                      autoComplete="current-password"
                      {...passwordForm.register("current_password")}
                      placeholder="Enter your current password"
                      className="mt-1.5"
                      error={passwordForm.formState.errors.current_password?.message}
                    />
                  </div>

                  <div className="border-t border-line pt-5">
                    <label htmlFor="new-password" className="text-[13px] font-medium text-ink-2">
                      New password
                    </label>
                    <Input
                      id="new-password"
                      type="password"
                      autoComplete="new-password"
                      {...passwordForm.register("new_password")}
                      placeholder="At least 8 characters"
                      className="mt-1.5"
                      error={passwordForm.formState.errors.new_password?.message}
                    />
                  </div>

                  <div>
                    <label
                      htmlFor="confirm-password"
                      className="text-[13px] font-medium text-ink-2"
                    >
                      Repeat new password
                    </label>
                    <Input
                      id="confirm-password"
                      type="password"
                      autoComplete="new-password"
                      {...passwordForm.register("confirm_password")}
                      placeholder="Repeat the new password"
                      className="mt-1.5"
                      error={passwordForm.formState.errors.confirm_password?.message}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-3 border-t border-line pt-5">
                    <Button type="submit" loading={passwordLoading}>
                      Change password
                    </Button>
                    <p className="text-[12px] text-muted">
                      You will be signed out after the change.
                    </p>
                  </div>
                </form>
              </div>
            </section>
          )}

          {section === "preferences" && (
            <section className="rounded-lg border border-line bg-cream">
              <div className="border-b border-line px-5 py-3">
                <h2 className="text-lg text-ink">Preferences</h2>
                <p className="mt-0.5 text-[12px] text-muted">
                  How bill amounts are displayed across the app.
                </p>
              </div>
              <div className="p-5">
                <p className="text-[13px] font-medium text-ink-2">Theme</p>
                <div className="mt-2.5">
                  <ThemePicker />
                </div>
                <p className="mt-2 max-w-md text-[12px] leading-relaxed text-muted">
                  System follows the setting on this device. The choice is saved in this browser.
                </p>

                <div className="mt-6 border-t border-line pt-5">
                  <p className="text-[13px] font-medium text-ink-2">Display currency</p>
                </div>
                <div
                  role="group"
                  aria-label="Display currency"
                  className="mt-2.5 overflow-hidden rounded-lg border border-line"
                >
                  {CURRENCY_CODES.map((code) => {
                    const currency = CURRENCIES[code]
                    const isSelected = user.preferred_currency === code
                    const isSaving = currencySaving === code
                    return (
                      <button
                        key={code}
                        type="button"
                        aria-pressed={isSelected}
                        disabled={currencySaving !== null}
                        onClick={() => void onCurrencySelect(code)}
                        className={cn(
                          "flex min-h-11 w-full items-center gap-3 border-b border-line px-4 py-2.5 text-left transition-colors last:border-b-0 disabled:opacity-60",
                          isSelected ? "bg-paper-2" : "hover:bg-paper-2/60"
                        )}
                      >
                        <span className="num w-9 shrink-0 text-[13px] text-ink-2">
                          {currency.symbol}
                        </span>
                        <span className="flex-1 text-[13px] text-ink">{currency.name}</span>
                        <span className="num text-[11px] text-muted">{code}</span>
                        {isSaving ? (
                          <Loader2 className="h-4 w-4 shrink-0 animate-spin text-muted" />
                        ) : isSelected ? (
                          <Check className="h-4 w-4 shrink-0 text-gold-deep" strokeWidth={1.8} />
                        ) : null}
                      </button>
                    )
                  })}
                </div>
                <p className="mt-3 max-w-md text-[12px] leading-relaxed text-muted">
                  Saved to your account. The server converts every bill amount at its live rate, and
                  falls back to naira when a rate is unavailable.
                </p>
              </div>
            </section>
          )}

          {section === "ai" && (
            <section className="rounded-lg border border-line bg-cream">
              <div className="border-b border-line px-5 py-3">
                <h2 className="text-lg text-ink">AI access</h2>
                <p className="mt-0.5 text-[12px] text-muted">
                  Prepaid inference credits and API keys for the zutility inference API.
                </p>
              </div>
              <div className="space-y-5 p-5">
                <div className="flex flex-wrap items-baseline justify-between gap-3">
                  <div>
                    <p className="text-[13px] font-medium text-ink-2">Available credit</p>
                    <p className="mt-1 text-[12px] text-muted">
                      {aiAccount?.available_usd ?? "0.000000"} USD
                    </p>
                  </div>
                  <Button
                    type="button"
                    variant="ghost"
                    loading={aiLoading}
                    onClick={() => void loadAiAccount()}
                  >
                    Refresh
                  </Button>
                </div>

                <p className="rounded-md border border-line bg-paper-2/50 px-3 py-2 text-[12px] leading-relaxed text-muted">
                  API base URL: <code className="text-ink-2">{getApiBaseUrl()}/api/v1/inference/v1</code>
                </p>

                {aiNewKey && (
                  <div className="rounded-md border border-gold/50 bg-paper-2/60 p-4">
                    <div className="flex items-start gap-2">
                      <KeyRound className="mt-0.5 h-4 w-4 shrink-0 text-gold-deep" />
                      <div className="min-w-0 flex-1">
                        <p className="text-[13px] font-medium text-ink">
                          Copy this key now. It will not be shown again.
                        </p>
                        <code className="mt-2 block break-all rounded border border-line bg-cream px-2.5 py-2 text-[12px] text-ink-2">
                          {aiNewKey.key}
                        </code>
                        <Button
                          type="button"
                          variant="secondary"
                          className="mt-3"
                          onClick={() => void onCopyAiKey()}
                        >
                          <Copy className="h-4 w-4" />
                          Copy key
                        </Button>
                      </div>
                    </div>
                  </div>
                )}

                {activeAiKey ? (
                  <div className="space-y-3 border-t border-line pt-5">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div>
                        <p className="text-[13px] font-medium text-ink-2">Active API key</p>
                        <p className="mt-1 text-[12px] text-muted">
                          {activeAiKey.label || "Unnamed key"} · prefix{" "}
                          <span className="num">{activeAiKey.prefix}</span>
                        </p>
                      </div>
                      <Button
                        type="button"
                        variant="secondary"
                        loading={aiKeyLoading}
                        onClick={() => void onRevokeAiKey(activeAiKey.id)}
                      >
                        Revoke key
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="space-y-3 border-t border-line pt-5">
                    <label htmlFor="ai-key-label" className="text-[13px] font-medium text-ink-2">
                      Create an API key
                    </label>
                    <div className="flex max-w-md flex-wrap items-end gap-2">
                      <Input
                        id="ai-key-label"
                        value={aiLabel}
                        onChange={(event) => setAiLabel(event.target.value)}
                        placeholder="Laptop or agent"
                        maxLength={64}
                        className="min-w-[200px] flex-1"
                      />
                      <Button
                        type="button"
                        loading={aiKeyLoading}
                        disabled={!user.email_verified}
                        onClick={() => void onCreateAiKey()}
                      >
                        Create key
                      </Button>
                    </div>
                    {!user.email_verified && (
                      <p className="text-[12px] text-rust">Verify your email before creating a key.</p>
                    )}
                  </div>
                )}
              </div>
            </section>
          )}

          {section === "danger" && (
            <section className="rounded-lg border border-line bg-cream">
              <div className="flex items-start gap-2.5 border-b border-line px-5 py-3">
                <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-rust" strokeWidth={1.6} />
                <div>
                  <h2 className="text-lg text-ink">Danger zone</h2>
                  <p className="mt-0.5 text-[12px] text-muted">Actions that cannot be undone.</p>
                </div>
              </div>
              <div className="p-5">
                <p className="text-[14px] text-ink">Delete this account</p>
                <p className="mt-1 max-w-md text-[13px] leading-relaxed text-ink-2">
                  This permanently deletes your account and all associated data. You will be signed
                  out immediately.
                </p>

                {deleteConfirmOpen ? (
                  <form
                    onSubmit={deleteForm.handleSubmit(onDeleteSubmit, focusDeleteError)}
                    className="mt-5 max-w-sm space-y-4 border-t border-line pt-5"
                  >
                    <div>
                      <label
                        htmlFor="delete-password"
                        className="text-[13px] font-medium text-ink-2"
                      >
                        Confirm your password
                      </label>
                      <Input
                        id="delete-password"
                        type="password"
                        autoComplete="current-password"
                        {...deleteForm.register("password")}
                        placeholder="Enter your password"
                        className="mt-1.5"
                        error={deleteForm.formState.errors.password?.message}
                      />
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button type="submit" variant="danger" loading={deleteLoading}>
                        Delete account
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        onClick={() => {
                          setDeleteConfirmOpen(false)
                          deleteForm.reset()
                        }}
                      >
                        Cancel
                      </Button>
                    </div>
                  </form>
                ) : (
                  <Button
                    type="button"
                    variant="secondary"
                    className="mt-4 border-line-strong text-rust hover:bg-paper-2"
                    onClick={() => setDeleteConfirmOpen(true)}
                  >
                    Delete account
                  </Button>
                )}
              </div>
            </section>
          )}
        </div>
      </div>
    </div>
  )
}
