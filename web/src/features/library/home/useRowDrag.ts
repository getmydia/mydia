import { type PointerEvent, useCallback, useEffect, useRef, useState } from "react";

/** Where a row sits in its scroll container, measured when the drag starts. */
export type RowBox = { top: number; height: number };

type Drag = { key: string; order: string; from: number; to: number; dy: number; step: number };

type Session = {
  key: string;
  pointerId: number;
  /** The keys the boxes were measured for: once they change, the drag no longer counts. */
  order: string;
  from: number;
  to: number;
  boxes: RowBox[];
  step: number;
  startY: number;
  y: number;
  moved: boolean;
  scroller: Element | null;
  startScroll: number;
  frame: number;
};

/** How close to the scroll container's edge the pointer starts scrolling it, in pixels. */
const EDGE = 48;
const MAX_SCROLL_STEP = 12;

/** The index row `from` lands on once moved by `dy`: it passes a row on covering half of it. */
export function dropIndex(boxes: RowBox[], from: number, dy: number): number {
  const row = boxes[from];
  if (!row) {
    return from;
  }
  const top = row.top + dy;
  const bottom = top + row.height;
  const above = boxes.slice(0, from).filter((b) => top < b.top + b.height / 2).length;
  const below = boxes.slice(from + 1).filter((b) => bottom > b.top + b.height / 2).length;
  return from - above + below;
}

export function moveTo<K>(keys: K[], from: number, to: number): K[] {
  const next = [...keys];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

/** How far to scroll this frame for a pointer at `y`: faster the closer it is to an edge. */
function scrollStep(scroller: Element, y: number): number {
  const { top, bottom } = scroller.getBoundingClientRect();
  const over = y < top + EDGE ? y - (top + EDGE) : Math.max(y - (bottom - EDGE), 0);
  return Math.max(-1, Math.min(1, over / EDGE)) * MAX_SCROLL_STEP;
}

/**
 * Drag to reorder a vertical list by a handle in each row, with a mouse, pen or finger. Rows
 * only move by CSS transform until the drop, so the handle never leaves the document and keeps
 * its pointer capture. Dragging near an edge of the enclosing `.modal-box` scrolls it.
 */
export function useRowDrag<K extends string>(keys: K[], onDrop: (keys: K[]) => void) {
  const order = keys.join();
  const listRef = useRef<HTMLDivElement>(null);
  const session = useRef<Session | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);

  const update = useCallback(() => {
    const s = session.current;
    const row = s?.boxes[s.from];
    const first = s?.boxes[0];
    const last = s?.boxes.at(-1);
    if (!s || !row || !first || !last) {
      return;
    }
    const moved = s.y - s.startY + ((s.scroller?.scrollTop ?? 0) - s.startScroll);
    // The row stays inside the list, so it cannot stretch the container it scrolls.
    const lowest = last.top + last.height - row.height - row.top;
    const dy = Math.max(first.top - row.top, Math.min(lowest, moved));
    s.to = dropIndex(s.boxes, s.from, dy);
    setDrag({ key: s.key, order: s.order, from: s.from, to: s.to, dy, step: s.step });
  }, []);

  const stop = useCallback(() => {
    if (session.current) {
      cancelAnimationFrame(session.current.frame);
    }
    session.current = null;
    setDrag(null);
  }, []);

  useEffect(() => stop, [stop]);

  const start = (key: K, e: PointerEvent<HTMLElement>) => {
    const list = listRef.current;
    if (!list || e.button !== 0 || !e.isPrimary || session.current) {
      return;
    }
    const scroller = list.closest(".modal-box");
    const startScroll = scroller?.scrollTop ?? 0;
    const boxes = [...list.children].map((el) => {
      const { top, height } = el.getBoundingClientRect();
      return { top: top + startScroll, height };
    });
    const from = keys.indexOf(key);
    const [a, b] = boxes;
    const gap = a && b ? b.top - a.top - a.height : 0;
    e.currentTarget.setPointerCapture(e.pointerId);
    const s: Session = {
      key,
      pointerId: e.pointerId,
      order,
      from,
      to: from,
      boxes,
      step: (boxes[from]?.height ?? 0) + gap,
      startY: e.clientY,
      y: e.clientY,
      moved: false,
      scroller,
      startScroll,
      frame: 0,
    };
    session.current = s;
    const tick = () => {
      if (scroller && s.moved) {
        const before = scroller.scrollTop;
        scroller.scrollTop += scrollStep(scroller, s.y);
        if (scroller.scrollTop !== before) {
          update();
        }
      }
      s.frame = requestAnimationFrame(tick);
    };
    s.frame = requestAnimationFrame(tick);
    update();
  };

  /** The running drag, when `e` comes from the pointer that started it. */
  const sessionOf = (e: PointerEvent<HTMLElement>) =>
    session.current?.pointerId === e.pointerId ? session.current : null;
  const cancel = (e: PointerEvent<HTMLElement>) => {
    if (sessionOf(e)) {
      stop();
    }
  };

  const handleProps = (key: K) => ({
    onPointerDown: (e: PointerEvent<HTMLElement>) => start(key, e),
    onPointerMove: (e: PointerEvent<HTMLElement>) => {
      const s = sessionOf(e);
      if (s) {
        s.y = e.clientY;
        s.moved = true;
        update();
      }
    },
    onPointerUp: (e: PointerEvent<HTMLElement>) => {
      const s = sessionOf(e);
      if (!s) {
        return;
      }
      stop();
      if (s.to !== s.from && s.order === order) {
        onDrop(moveTo(keys, s.from, s.to));
      }
    },
    onPointerCancel: cancel,
    onLostPointerCapture: cancel,
  });

  const rowProps = (key: K, index: number) => {
    if (drag?.order !== order) {
      return { className: "bg-base-200/50" };
    }
    if (drag.key === key) {
      return {
        className: "relative z-10 bg-base-200 shadow-lg",
        style: { transform: `translateY(${drag.dy}px)` },
      };
    }
    const shift =
      index > drag.from && index <= drag.to
        ? -drag.step
        : index < drag.from && index >= drag.to
          ? drag.step
          : 0;
    return {
      className: "bg-base-200/50 motion-safe:transition-transform",
      style: { transform: `translateY(${shift}px)` },
    };
  };

  return { listRef, handleProps, rowProps };
}
