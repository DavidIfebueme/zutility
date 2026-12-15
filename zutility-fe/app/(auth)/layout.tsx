import type { ReactNode } from "react"
import { AppToaster } from "@/components/ui/app-toaster"

export default function AuthLayout({ children }: { children: ReactNode }) {
  return (
    <>
      {children}
      <AppToaster />
    </>
  )
}
