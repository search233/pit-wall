/** Bounded, chronological history on the session clock (including accelerated replay). */
export class TimeRing<T extends { time: number }> {
  private readonly slots: (T | undefined)[]
  private head = 0
  length = 0

  constructor(
    capacity: number,
    private readonly windowMs: number,
  ) {
    this.slots = new Array(capacity)
  }

  at(index: number): T | undefined {
    if (index < 0 || index >= this.length) return undefined
    return this.slots[(this.head + index) % this.slots.length]
  }

  clear() {
    this.slots.fill(undefined)
    this.length = 0
    this.head = 0
  }

  push(value: T) {
    const last = this.at(this.length - 1)
    if (last && value.time < last.time) this.clear()
    if (last?.time === value.time) {
      this.slots[(this.head + this.length - 1) % this.slots.length] = value
      return
    }
    while (
      this.length &&
      (this.length === this.slots.length ||
        this.at(0)!.time < value.time - this.windowMs)
    ) {
      this.slots[this.head] = undefined
      this.head = (this.head + 1) % this.slots.length
      this.length--
    }
    this.slots[(this.head + this.length++) % this.slots.length] = value
  }

  floor(time: number) {
    let lo = 0,
      hi = this.length
    while (lo < hi) {
      const mid = (lo + hi) >>> 1
      if (this.at(mid)!.time <= time) lo = mid + 1
      else hi = mid
    }
    return lo - 1
  }

  *values() {
    for (let i = 0; i < this.length; i++) yield this.at(i)!
  }
}
