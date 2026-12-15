"use client"

import { Toaster } from "sonner"
import { useTheme } from "@/components/theme-provider"

export function AppToaster() {
  const { resolvedTheme } = useTheme()

  return (
    <Toaster
      theme={resolvedTheme}
      position="bottom-right"
      toastOptions={{
        style: {
          background: "var(--cream)",
          border: "1px solid var(--line)",
          color: "var(--ink)",
          borderRadius: "8px",
        },
      }}
    />
  )
}
