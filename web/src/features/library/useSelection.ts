import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Selection mode of a list of cards or rows. `ids` are the ones on screen, in order: a Shift-click
 * gives every one from the last clicked to this one the clicked one's new state. Esc ends it.
 */
export function useSelection(ids: string[]) {
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const shiftHeld = useRef(false);
  const rangeStart = useRef<string | null>(null);
  const revision = useRef(0);

  useEffect(() => {
    // Captured on the document, so it is read before any card's or checkbox's own handler.
    const onClick = (e: MouseEvent) => {
      shiftHeld.current = e.shiftKey;
    };
    document.addEventListener("click", onClick, true);
    return () => document.removeEventListener("click", onClick, true);
  }, []);

  const clear = useCallback(() => {
    rangeStart.current = null;
    revision.current += 1;
    setSelected(new Set());
  }, []);
  const end = useCallback(() => {
    setSelecting(false);
    clear();
  }, [clear]);
  // Taken when a request starts: tells its answer whether the selection is still as it was then.
  const track = () => {
    const started = revision.current;
    return () => revision.current === started;
  };
  const select = (chosen: Iterable<string>) => {
    revision.current += 1;
    setSelected(new Set(chosen));
  };
  /** Takes items that are gone out of whatever is selected now. */
  const deselect = (gone: string[]) =>
    setSelected((s) => new Set([...s].filter((id) => !gone.includes(id))));
  // Esc leaves selection mode, as in Elixir.
  useEffect(() => {
    if (!selecting) {
      return;
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        end();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [selecting, end]);

  const toggle = (id: string) => {
    const from = shiftHeld.current && rangeStart.current ? ids.indexOf(rangeStart.current) : -1;
    const to = ids.indexOf(id);
    const range = from < 0 ? [id] : ids.slice(Math.min(from, to), Math.max(from, to) + 1);
    rangeStart.current = id;
    revision.current += 1;
    setSelected((s) => {
      const next = new Set(s);
      for (const each of range) {
        if (s.has(id)) {
          next.delete(each);
        } else {
          next.add(each);
        }
      }
      return next;
    });
  };
  const startWith = (id: string) => {
    rangeStart.current = id;
    setSelecting(true);
    setSelected((s) => new Set(s).add(id));
  };
  return {
    selecting,
    setSelecting,
    selected,
    select,
    toggle,
    startWith,
    clear,
    end,
    track,
    deselect,
  };
}
