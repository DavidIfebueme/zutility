"use client"

import * as React from "react"
import Link from "next/link"
import { Menu, X } from "lucide-react"
import { Button } from "@/components/ui/button"
import { WordmarkLink } from "@/components/ui/wordmark"
import { RateTicker } from "@/components/ui/rate-ticker"
import { ThemeToggle } from "@/components/theme-provider"
import { useFocusTrap } from "@/lib/hooks/useFocusTrap"

const NAV = [
  { href: "/how-it-works", label: "How it works" },
  { href: "/#rates", label: "Rates" },
  { href: "/support", label: "Support" },
]

export function SiteHeader() {
  const [menuOpen, setMenuOpen] = React.useState(false)
  const panelRef = React.useRef<HTMLDivElement>(null)
  const closeMenu = React.useCallback(() => setMenuOpen(false), [])
  useFocusTrap(menuOpen, panelRef, closeMenu)

  return (
    <header className="sticky top-0 z-40 border-b border-line bg-paper/90 backdrop-blur-sm">
      <div className="mx-auto flex h-16 max-w-6xl items-center justify-between gap-4 px-5">
        <div className="flex items-center gap-8">
          <WordmarkLink />
          <nav className="hidden items-center gap-6 md:flex" aria-label="Main">
            {NAV.map((item) => (
              <Link
                key={item.href}
                href={item.href}
                className="u-link text-[13px] text-muted transition-colors hover:text-ink"
              >
                {item.label}
              </Link>
            ))}
          </nav>
        </div>
        <div className="flex items-center gap-1.5">
          <RateTicker className="mr-2 hidden lg:flex" />
          <ThemeToggle />
          <Button asChild variant="ghost" size="sm" className="hidden sm:inline-flex">
            <Link href="/login">Sign in</Link>
          </Button>
          <Button asChild size="sm" className="hidden sm:inline-flex">
            <Link href="/pay">Pay a bill</Link>
          </Button>
          <button
            type="button"
            onClick={() => setMenuOpen(true)}
            className="flex h-11 w-11 items-center justify-center rounded-md text-ink md:hidden"
            aria-label="Open menu"
            aria-expanded={menuOpen}
            aria-controls="marketing-menu"
          >
            <Menu className="h-5 w-5" strokeWidth={1.7} />
          </button>
        </div>
      </div>

      {menuOpen && (
        <div className="fixed inset-0 z-50 md:hidden">
          <div
            className="absolute inset-0 bg-vault/40"
            onClick={closeMenu}
            aria-hidden="true"
          />
          <div
            ref={panelRef}
            id="marketing-menu"
            role="dialog"
            aria-modal="true"
            aria-label="Site menu"
            tabIndex={-1}
            className="relative ml-auto flex h-full w-72 max-w-[85vw] flex-col border-l border-line bg-paper-2 p-5"
          >
            <div className="flex items-center justify-between">
              <WordmarkLink />
              <button
                type="button"
                onClick={closeMenu}
                className="flex h-11 w-11 items-center justify-center rounded-md text-muted"
                aria-label="Close menu"
              >
                <X className="h-5 w-5" strokeWidth={1.7} />
              </button>
            </div>

            <nav className="mt-6 flex flex-col gap-1" aria-label="Mobile main">
              {NAV.map((item) => (
                <Link
                  key={item.href}
                  href={item.href}
                  onClick={closeMenu}
                  className="flex min-h-11 items-center rounded-md px-2 text-[14px] text-ink-2 transition-colors hover:bg-cream hover:text-ink"
                >
                  {item.label}
                </Link>
              ))}
            </nav>

            <div className="mt-6 space-y-3 border-t border-line pt-5">
              <RateTicker />
              <Button asChild variant="secondary" className="w-full">
                <Link href="/login" onClick={closeMenu}>
                  Sign in
                </Link>
              </Button>
              <Button asChild className="w-full">
                <Link href="/pay" onClick={closeMenu}>
                  Pay a bill
                </Link>
              </Button>
            </div>
          </div>
        </div>
      )}
    </header>
  )
}
