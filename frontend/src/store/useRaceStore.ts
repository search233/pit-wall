import { create } from 'zustand'
import type { PitWallFrame } from '../types/generated/PitWallFrame'
import type { PlaybackStatus } from '../types/generated/PlaybackStatus'
import type { SetDelay } from '../types/generated/SetDelay'
import type { ReplaySeekRequest } from '../types/generated/ReplaySeekRequest'
import type { ReplaySpeedRequest } from '../types/generated/ReplaySpeedRequest'
import type { LoadReplayRequest } from '../types/generated/LoadReplayRequest'

type Command =
  'play' | 'pause' | 'speed' | 'seek' | 'load' | 'startLive' | 'stopLive'
type Body = ReplaySeekRequest | ReplaySpeedRequest | LoadReplayRequest
export type Connection = 'connecting' | 'connected' | 'reconnecting' | 'offline'

interface RaceStore {
  previousFrame: PitWallFrame | null
  receivedAt: number
  previousReceivedAt: number
  timeline: number
  frame: PitWallFrame | null
  status: PlaybackStatus | null
  connection: Connection
  delayMs: number
  focus: string | null
  comparison: string | null
  busy: boolean
  error: string | null
  start(): () => void
  setDelayMs(ms: number): void
  selectFocus(number: string): void
  compare(number: string | null): void
  command(action: Command, body?: Body): Promise<void>
}

export function createRaceStore() {
  let socket: WebSocket | null = null
  let retry: ReturnType<typeof setTimeout> | undefined
  let poll: ReturnType<typeof setInterval> | undefined
  let attempts = 0
  let pendingAcks = 0
  let running = false
  let revision = 0
  let statusRequest = 0
  let polling: AbortController | null = null
  return create<RaceStore>((set, get) => {
    function close() {
      clearTimeout(retry)
      const previous = socket
      socket = null
      previous?.close()
      pendingAcks = 0
    }
    function open() {
      close()
      if (!running) return
      const requested = get().delayMs
      const url = new URL('/ws/live', window.location.href)
      url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
      url.searchParams.set('delay_ms', String(requested))
      url.searchParams.set('confirm_delay', 'true')
      url.searchParams.set('timeline_resets', 'true')
      const ws = new WebSocket(url)
      socket = ws
      ws.onopen = () => {
        if (ws !== socket) return
        set({ connection: 'connected' })
        if (requested !== get().delayMs) sendDelay(get().delayMs)
      }
      ws.onmessage = ({ data }) => {
        if (ws !== socket) return
        let value
        try {
          value = JSON.parse(data)
        } catch {
          return
        }
        if (!value || typeof value !== 'object') return
        if (value.type === 'timeline_reset') {
          statusRequest++
          polling?.abort()
          polling = null
          set((old) => ({
            timeline: old.timeline + 1,
            frame: null,
            previousFrame: null,
            focus: null,
            comparison: null,
            status: null,
          }))
          void refresh()
          return
        }
        if ('delay_ms' in value) {
          pendingAcks = Math.max(0, pendingAcks - 1)
          return
        }
        if (
          pendingAcks ||
          !Array.isArray(value.state?.drivers) ||
          !Array.isArray(value.state?.messages) ||
          typeof value.sequence !== 'number' ||
          !Number.isFinite(value.timestamp_ms) ||
          typeof value.timestamp !== 'string'
        )
          return
        const frame: PitWallFrame = value
        attempts = 0
        const old = get()
        if (
          old.frame?.timestamp === frame.timestamp &&
          old.frame.sequence === frame.sequence
        )
          return
        const drivers = frame.state.drivers
        const focus = drivers.some((d) => d.number === old.focus)
          ? old.focus
          : (drivers[0]?.number ?? null)
        const comparison = drivers.some(
          (d) => d.number === old.comparison && d.number !== focus,
        )
          ? old.comparison
          : null
        const receivedAt = performance.now()
        const previous = old.frame
        const elapsed = receivedAt - old.receivedAt
        const speed = old.status?.mode === 'replay' ? old.status.speed || 1 : 1
        const continuous =
          previous &&
          frame.sequence > previous.sequence &&
          frame.timestamp_ms >= previous.timestamp_ms &&
          frame.timestamp_ms - previous.timestamp_ms <=
            Math.max(2000, (elapsed + 250) * speed * 2)
        set({
          frame,
          focus,
          comparison,
          receivedAt,
          previousFrame: continuous ? previous : null,
          previousReceivedAt: old.receivedAt,
          timeline: continuous ? old.timeline : old.timeline + 1,
        })
      }
      ws.onerror = () => {
        if (ws === socket) ws.close()
      }
      ws.onclose = () => {
        if (ws !== socket || !running) return
        socket = null
        set({ connection: 'reconnecting', frame: null, previousFrame: null })
        retry = setTimeout(
          open,
          Math.min(30000, 1000 * 2 ** Math.min(attempts++, 5)),
        )
      }
    }
    function sendDelay(ms: number) {
      if (socket?.readyState === WebSocket.OPEN) {
        pendingAcks++
        socket.send(JSON.stringify({ delay_ms: ms } satisfies SetDelay))
      }
    }
    async function refresh() {
      if (get().busy || polling) return
      const controller = new AbortController()
      polling = controller
      const id = ++statusRequest
      try {
        const response = await fetch('/api/status', {
          signal: controller.signal,
        })
        if (!response.ok) throw new Error('状态查询失败')
        const status: PlaybackStatus = await response.json()
        if (id !== statusRequest || !running) return
        const old = get().status
        if (old && (old.file !== status.file || old.mode !== status.mode)) {
          set({
            frame: null,
            previousFrame: null,
            focus: null,
            comparison: null,
          })
          open()
        }
        set({ status })
      } catch {
        if (id === statusRequest && running) set({ status: null })
      } finally {
        if (polling === controller) polling = null
      }
    }
    return {
      frame: null,
      previousFrame: null,
      receivedAt: 0,
      previousReceivedAt: 0,
      timeline: 0,
      status: null,
      connection: 'offline',
      delayMs: 0,
      focus: null,
      comparison: null,
      busy: false,
      error: null,
      start() {
        const generation = ++revision
        running = true
        attempts = 0
        set({ connection: 'connecting' })
        open()
        clearInterval(poll)
        void refresh()
        poll = setInterval(refresh, 1000)
        return () => {
          if (revision !== generation) return
          running = false
          revision++
          statusRequest++
          polling?.abort()
          polling = null
          close()
          clearInterval(poll)
          set({
            connection: 'offline',
            frame: null,
            previousFrame: null,
            busy: false,
          })
        }
      },
      setDelayMs(value) {
        if (!Number.isFinite(value)) return
        const ms = Math.max(0, Math.min(180000, Math.round(value / 500) * 500))
        if (ms === get().delayMs) return
        set({ delayMs: ms, frame: null, previousFrame: null })
        sendDelay(ms)
      },
      selectFocus(focus) {
        set({
          focus,
          comparison: get().comparison === focus ? null : get().comparison,
        })
      },
      compare(comparison) {
        set({ comparison: comparison === get().focus ? null : comparison })
      },
      async command(action, body) {
        if (get().busy) return
        const generation = revision
        const reset =
          action === 'startLive' ||
          action === 'stopLive' ||
          action === 'load' ||
          action === 'seek' ||
          (action === 'play' && get().status?.phase === 'ended')
        statusRequest++
        set({ busy: true, error: null })
        if (reset) {
          close()
          set({ frame: null, previousFrame: null, connection: 'connecting' })
        }
        try {
          const endpoint =
            action === 'startLive'
              ? '/api/live/start'
              : action === 'stopLive'
                ? '/api/live/stop'
                : '/api/replay/' + action
          const payload = action === 'startLive' ? {} : body
          const response = await fetch(endpoint, {
            method: 'POST',
            headers: payload
              ? { 'Content-Type': 'application/json' }
              : undefined,
            body: payload ? JSON.stringify(payload) : undefined,
          })
          const result = await response.json()
          if (!response.ok) throw new Error(result.error ?? '回放控制失败')
          if (generation === revision) set({ status: result })
        } catch (err) {
          if (generation === revision)
            set({ error: err instanceof Error ? err.message : '回放控制失败' })
        } finally {
          if (generation === revision) {
            set({ busy: false })
            if (reset) open()
          }
        }
      },
    }
  })
}
export const useRaceStore = createRaceStore()
