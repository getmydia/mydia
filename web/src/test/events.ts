/** Stands in for the browser's EventSource; `emit` delivers one SSE message. */
export class FakeEventSource {
  static last: FakeEventSource | null = null;
  listeners = new Map<string, ((e: MessageEvent) => void)[]>();
  constructor(public url: string) {
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  close() {}
  emit(topic: string, payload: unknown) {
    for (const fn of this.listeners.get(topic) ?? []) {
      fn(new MessageEvent(topic, { data: JSON.stringify({ topic, payload }) }));
    }
  }
}
