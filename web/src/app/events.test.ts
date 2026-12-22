import { QueryClient } from "@tanstack/react-query";
import { afterEach, expect, test, vi } from "vitest";
import { registerEventInvalidations, startLiveEvents, subscribeEvent } from "./events";

class FakeSource extends EventTarget {
  static last: FakeSource;
  constructor() {
    super();
    FakeSource.last = this;
  }
  close() {}
  emit(topic: string) {
    this.dispatchEvent(new MessageEvent(topic, { data: JSON.stringify({ payload: { n: 1 } }) }));
  }
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test("a_burst_of_events_refetches_at_once_and_then_once_a_second", () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", FakeSource);
  registerEventInvalidations("test.burst", [["burst"]]);
  const client = new QueryClient();
  const invalidate = vi.spyOn(client, "invalidateQueries").mockResolvedValue();
  const payloads = vi.fn();
  const unsubscribe = subscribeEvent("test.burst", payloads);
  const stop = startLiveEvents(client);

  for (let i = 0; i < 20; i += 1) {
    FakeSource.last.emit("test.burst");
  }
  expect(invalidate).toHaveBeenCalledTimes(1);
  // Subscribers still see every event.
  expect(payloads).toHaveBeenCalledTimes(20);
  vi.advanceTimersByTime(1000);
  expect(invalidate).toHaveBeenCalledTimes(2);
  vi.advanceTimersByTime(5000);
  expect(invalidate).toHaveBeenCalledTimes(2);

  FakeSource.last.emit("test.burst");
  expect(invalidate).toHaveBeenCalledTimes(3);
  FakeSource.last.emit("test.burst");
  stop();
  vi.advanceTimersByTime(5000);
  expect(invalidate).toHaveBeenCalledTimes(3);
  unsubscribe();
});
