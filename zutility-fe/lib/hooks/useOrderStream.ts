"use client"

import { useState, useEffect, useRef } from 'react'
import { getWsBaseUrl } from '../api'
import { OrderStatus, OrderStreamEvent } from '../types'

interface UseOrderStreamReturn {
  status: OrderStatus
  confirmations: number
  latestEvent: OrderStreamEvent | null
  isConnected: boolean
}

interface StreamState {
  orderId: string | null
  status: OrderStatus
  confirmations: number
  latestEvent: OrderStreamEvent | null
  isConnected: boolean
}

const INITIAL_STATE: StreamState = {
  orderId: null,
  status: 'awaiting_payment',
  confirmations: 0,
  latestEvent: null,
  isConnected: false,
}

export function useOrderStream(orderId: string | null): UseOrderStreamReturn {
  const [stream, setStream] = useState<StreamState>(INITIAL_STATE)

  const wsRef = useRef<WebSocket | null>(null)
  const reconnectTimeoutRef = useRef<NodeJS.Timeout | null>(null)
  const backoffRef = useRef(1000)

  useEffect(() => {
    if (!orderId) {
      return
    }

    backoffRef.current = 1000
    let isMounted = true
    let terminal = false

    const connect = () => {
      if (!isMounted || terminal) return

      const wsUrl = `${getWsBaseUrl()}/api/v1/orders/${orderId}/stream`
      const socket = new WebSocket(wsUrl)
      wsRef.current = socket

      socket.onopen = () => {
        if (!isMounted) return
        setStream((current) => ({ ...current, orderId, isConnected: true }))
        backoffRef.current = 1000
      }

      socket.onmessage = (message) => {
        if (!isMounted) return
        try {
          const event = JSON.parse(message.data) as OrderStreamEvent
          const update = (patch: Partial<StreamState>) => {
            setStream((current) => ({ ...current, orderId, latestEvent: event, ...patch }))
          }

          if (event.event === 'payment_detected' || event.event === 'confirmation') {
            update({ status: 'payment_detected', confirmations: event.confirmations })
          } else if (event.event === 'payment_confirmed') {
            update({ status: 'payment_confirmed', confirmations: event.confirmations })
          } else if (event.event === 'awaiting_claim') {
            update({ status: 'awaiting_claim' })
          } else if (event.event === 'dispatching') {
            update({ status: 'utility_dispatching' })
          } else if (event.event === 'completed') {
            update({ status: 'completed', isConnected: false })
            terminal = true
            socket.close()
          } else if (event.event === 'expired') {
            update({ status: 'expired', isConnected: false })
            terminal = true
            socket.close()
          } else if (event.event === 'failed') {
            update({ status: 'failed', isConnected: false })
            terminal = true
            socket.close()
          } else if (event.event === 'flagged') {
            update({ status: 'flagged_for_review' })
          } else if (event.event === 'cancelled') {
            update({ status: 'cancelled', isConnected: false })
            terminal = true
            socket.close()
          } else if (event.event === 'reversed') {
            update({ status: 'reversed', isConnected: false })
            terminal = true
            socket.close()
          }
        } catch {
          setStream((current) => ({ ...current, orderId, isConnected: false }))
          socket.close()
        }
      }

      socket.onclose = () => {
        if (!isMounted) return
        setStream((current) => ({ ...current, orderId, isConnected: false }))
        wsRef.current = null

        if (terminal) return

        const wait = backoffRef.current
        backoffRef.current = Math.min(wait * 2, 15000)
        reconnectTimeoutRef.current = setTimeout(connect, wait)
      }

      socket.onerror = () => {
        if (!isMounted) return
        setStream((current) => ({ ...current, orderId, isConnected: false }))
      }
    }

    connect()

    return () => {
      isMounted = false
      terminal = true
      const ws = wsRef.current
      if (ws) {
        ws.close()
      }
      const timeout = reconnectTimeoutRef.current
      if (timeout) {
        clearTimeout(timeout)
      }
    }
  }, [orderId])

  if (!orderId || stream.orderId !== orderId) {
    return {
      status: INITIAL_STATE.status,
      confirmations: INITIAL_STATE.confirmations,
      latestEvent: INITIAL_STATE.latestEvent,
      isConnected: INITIAL_STATE.isConnected,
    }
  }

  return {
    status: stream.status,
    confirmations: stream.confirmations,
    latestEvent: stream.latestEvent,
    isConnected: stream.isConnected,
  }
}
