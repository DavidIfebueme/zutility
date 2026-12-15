"use client"

import * as React from "react"
import { apiGet, apiPost } from "@/lib/api"

export interface Notification {
  id: string
  order_id: string | null
  type: string
  title: string
  body: string
  detail: Record<string, unknown>
  read: boolean
  created_at: string
}

let sharedUnread = 0
let unreadLoaded = false
const unreadListeners = new Set<(count: number, loaded: boolean) => void>()
let unreadTimer: ReturnType<typeof setInterval> | null = null

async function pollUnread() {
  const result = await apiGet<{ count: number }>("/api/v1/notifications/unread-count").catch(
    () => null
  )
  if (!result) return
  sharedUnread = result.count
  unreadLoaded = true
  unreadListeners.forEach((listener) => listener(sharedUnread, unreadLoaded))
}

function publishUnread(count: number) {
  sharedUnread = Math.max(0, count)
  unreadListeners.forEach((listener) => listener(sharedUnread, unreadLoaded))
}

function subscribeUnread(listener: (count: number, loaded: boolean) => void) {
  unreadListeners.add(listener)
  listener(sharedUnread, unreadLoaded)
  if (!unreadTimer) {
    void pollUnread()
    unreadTimer = setInterval(pollUnread, 30000)
  }
  return () => {
    unreadListeners.delete(listener)
    if (unreadListeners.size === 0 && unreadTimer) {
      clearInterval(unreadTimer)
      unreadTimer = null
      sharedUnread = 0
      unreadLoaded = false
    }
  }
}

export function useNotifications() {
  const [notifications, setNotifications] = React.useState<Notification[]>([])
  const [unreadCount, setUnreadCount] = React.useState(sharedUnread)
  const [loading, setLoading] = React.useState(!unreadLoaded)

  const fetchNotifications = React.useCallback(async () => {
    try {
      const res = await apiGet<Notification[]>("/api/v1/notifications")
      setNotifications(res)
    } catch {}
  }, [])

  const markRead = React.useCallback(async (id: string) => {
    try {
      await apiPost(`/api/v1/notifications/${id}/read`, {})
      setNotifications((prev) =>
        prev.map((n) => (n.id === id ? { ...n, read: true } : n))
      )
      publishUnread(sharedUnread - 1)
    } catch {}
  }, [])

  const markAllRead = React.useCallback(async () => {
    try {
      await apiPost("/api/v1/notifications/mark-all-read", {})
      setNotifications((prev) => prev.map((n) => ({ ...n, read: true })))
      publishUnread(0)
    } catch {}
  }, [])

  React.useEffect(() => {
    return subscribeUnread((count, loaded) => {
      setUnreadCount(count)
      setLoading(!loaded)
    })
  }, [])

  return { notifications, unreadCount, loading, markRead, markAllRead, refresh: fetchNotifications }
}
