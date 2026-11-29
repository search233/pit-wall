import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRaceStore } from './useRaceStore'
import type { DriverState } from '../types/generated/DriverState'
import type { PitWallFrame } from '../types/generated/PitWallFrame'
import type { TimelineReset } from '../types/generated/TimelineReset'

class Socket {
  static OPEN = 1
  static all: Socket[] = []
  readyState = 0
  onopen: (() => void) | null = null
  onmessage: ((e: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  send = vi.fn()
  close = vi.fn()
  constructor(readonly url: URL) {
    Socket.all.push(this)
  }
  opened() {
    this.readyState = 1
    this.onopen?.()
  }
  deliver(value: unknown) {
    this.onmessage?.({ data: JSON.stringify(value) })
  }
}
function car(number: string): DriverState {
  return {
    number,
    abbreviation: null,
    full_name: null,
    team_name: null,
    team_color: null,
    position: null,
    status: 'racing',
    pit_lane_start: false,
    pit_stops: null,
    gap_to_leader: null,
    interval: null,
    last_lap_time: null,
    last_lap_color: null,
    best_lap_time: null,
    best_lap_color: null,
    sectors: [],
    tyre: null,
    coordinates: null,
    telemetry: null,
  }
}
function sample(sequence: number, ids = ['44', '4']): PitWallFrame {
  return {
    sequence,
    timestamp: '2025-01-01T00:00:00Z',
    timestamp_ms: sequence * 200,
    pit_predictions: {},
    state: {
      session_name: null,
      session_year: null,
      circuit_short_name: null,
      circuit_key: null,
      meeting_name: null,
      session_clock: null,
      current_lap: 1,
      total_laps: null,
      flag: 'green',
      drivers: ids.map(car),
      messages: [],
      sector_flags: {},
      weather: null,
    },
  }
}
const http = vi.fn()
let store: ReturnType<typeof createRaceStore>
let stop: () => void
beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('window', { location: { href: 'https://pit.test/' } })
  vi.stubGlobal('WebSocket', Socket)
  vi.stubGlobal('fetch', http)
  Socket.all = []
  http.mockReset().mockResolvedValue({
    ok: true,
    json: async () => ({ mode: 'replay', file: null }),
  })
  store = createRaceStore()
  stop = store.getState().start()
})
afterEach(() => {
  stop()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

it('keeps focus and comparison independent across frames and clears missing drivers', () => {
  const ws = Socket.all[0]
  ws.opened()
  ws.deliver(sample(1))
  expect(store.getState().focus).toBe('44')
  store.getState().compare('4')
  ws.deliver(sample(2))
  expect(store.getState().comparison).toBe('4')
  store.getState().selectFocus('4')
  expect(store.getState().comparison).toBeNull()
  ws.deliver(sample(3, ['44']))
  expect(store.getState().focus).toBe('44')
})
it('hides queued frames until the latest delay change has been confirmed', () => {
  const ws = Socket.all[0]
  ws.opened()
  ws.deliver(sample(1))
  store.getState().setDelayMs(1260)
  store.getState().setDelayMs(300000)
  expect(ws.send.mock.calls.map(([raw]) => JSON.parse(raw))).toEqual([
    { delay_ms: 1500 },
    { delay_ms: 180000 },
  ])
  ws.deliver(sample(2))
  ws.deliver({ delay_ms: 1500 })
  ws.deliver(sample(3))
  expect(store.getState().frame).toBeNull()
  ws.deliver({ delay_ms: 180000 })
  ws.deliver(sample(4))
  expect(store.getState().frame?.sequence).toBe(4)
})
it('reconnects with exponential backoff and restores the delay before receiving any data', () => {
  const first = Socket.all[0]
  first.onclose?.()
  store.getState().setDelayMs(6000)
  vi.advanceTimersByTime(999)
  expect(Socket.all).toHaveLength(1)
  vi.advanceTimersByTime(1)
  const second = Socket.all[1]
  expect(second.url.searchParams.get('delay_ms')).toBe('6000')
  second.onclose?.()
  vi.advanceTimersByTime(1999)
  expect(Socket.all).toHaveLength(2)
  vi.advanceTimersByTime(1)
  expect(Socket.all).toHaveLength(3)
  first.deliver(sample(1))
  expect(store.getState().frame).toBeNull()
  stop()
  vi.advanceTimersByTime(60000)
  expect(Socket.all).toHaveLength(3)
})
it('clears a shared timeline reset immediately while retaining the socket and pending delay', () => {
  const ws = Socket.all[0]
  expect(ws.url.searchParams.get('timeline_resets')).toBe('true')
  ws.opened()
  ws.deliver(sample(1))
  ws.deliver(sample(2))
  store.getState().compare('4')
  const before = store.getState().timeline
  const reset: TimelineReset = { type: 'timeline_reset' }
  ws.deliver(reset)
  expect(store.getState()).toMatchObject({
    frame: null, previousFrame: null, focus: null, comparison: null, timeline: before + 1,
  })
  expect(Socket.all).toHaveLength(1)

  store.getState().setDelayMs(1000)
  ws.deliver(reset)
  ws.deliver(sample(3))
  expect(store.getState().frame).toBeNull()
  expect(store.getState().delayMs).toBe(1000)
  ws.deliver({ delay_ms: 1000 })
  ws.deliver(sample(1, ['16']))
  expect(store.getState().focus).toBe('16')
  expect(store.getState().previousFrame).toBeNull()
})

it('applies delay changes made during the handshake', () => {
  const ws = Socket.all[0]
  store.getState().setDelayMs(1000)
  ws.opened()
  ws.deliver(sample(1))
  expect(store.getState().frame).toBeNull()
  expect(ws.send).toHaveBeenCalledWith('{"delay_ms":1000}')
})
it('posts typed replay commands, invalidates stale sockets after seek and reports API errors', async () => {
  const old = Socket.all[0]
  old.opened()
  await store.getState().command('seek', { target_timestamp_ms: 1500 })
  expect(http).toHaveBeenCalledWith(
    '/api/replay/seek',
    expect.objectContaining({
      method: 'POST',
      body: '{"target_timestamp_ms":1500}',
    }),
  )
  old.deliver(sample(1))
  expect(store.getState().frame).toBeNull()
  http.mockResolvedValueOnce({
    ok: false,
    json: async () => ({ error: 'load a recording first' }),
  })
  await store.getState().command('play')
  expect(store.getState().error).toBe('load a recording first')
  expect(store.getState().busy).toBe(false)
})

it('pairs only frames from the same continuous timeline', () => {
  const ws = Socket.all[0]
  ws.opened()
  ws.deliver(sample(1))
  const timeline = store.getState().timeline
  ws.deliver(sample(2))
  expect(store.getState().previousFrame?.sequence).toBe(1)
  expect(store.getState().timeline).toBe(timeline)
  ws.deliver(sample(101))
  expect(store.getState().previousFrame).toBeNull()
  expect(store.getState().timeline).toBe(timeline + 1)
  ws.deliver(sample(3))
  expect(store.getState().previousFrame).toBeNull()
  store.getState().setDelayMs(500)
  expect(store.getState().frame).toBeNull()
  ws.deliver({ delay_ms: 500 })
  ws.deliver(sample(4))
  expect(store.getState().previousFrame).toBeNull()
})
