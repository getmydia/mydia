/**
 * The Mydia wordmark (Elixir `Layouts.wordmark/1`, from
 * `design/brand/mydia-wordmark.svg`). The strokes take `currentColor`, so it
 * follows every theme. Decorative: put the name in a visually hidden element
 * beside it for screen readers.
 */
export function Wordmark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 610 230"
      aria-hidden="true"
      focusable="false"
      className={["text-base-content", className].filter(Boolean).join(" ")}
    >
      <g
        transform="translate(16 0)"
        fill="none"
        stroke="currentColor"
        strokeWidth="22"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M11 100V190M11 128A28 28 0 0 1 67 128V190M67 128A28 28 0 0 1 123 128V190" />
        <path d="M175 100V150A28 28 0 0 0 231 150V100M231 100V196A30 30 0 0 1 177 214" />
        <circle cx="328" cy="145" r="45" />
        <path d="M373 40V190" />
        <path d="M425 104V190" />
        <circle cx="522" cy="145" r="45" />
        <path d="M567 100V190" />
        <circle cx="425" cy="62" r="13" fill="currentColor" stroke="none" />
      </g>
    </svg>
  );
}
