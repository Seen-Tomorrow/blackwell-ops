import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";

type ProviderProfileSegmentOption = {
  id: string;
  label: ReactNode;
  title?: string;
  disabled?: boolean;
  /** Extra classes on the option button (e.g. animate-pulse while building). */
  className?: string;
  dataAttrs?: Record<string, string>;
};

export interface ProviderProfileSegmentProps {
  options: ProviderProfileSegmentOption[];
  selectedId: string;
  onSelect: (id: string) => void;
  ariaLabel: string;
  title?: string;
  disabled?: boolean;
  /**
   * `fit` — provider/profile bezel scale.
   * `compact` — smaller scale.
   */
  size?: "fit" | "compact";
  /**
   * `accent` — theme accent thumb.
   * `amber` — provider-pill secondary tokens.
   */
  tone?: "accent" | "amber";
  className?: string;
}

/**
 * DEDICATED provider + binary-profile selector segmented switch.
 *
 * Forked from the shared measured-thumb core so the provider/profile bar can
 * evolve independently (build-state animations, profile gating, future
 * provider features) without interfering with — or being constrained by —
 * the other segment instances (header nav, cockpit flags, GPU bezel,
 * config toggles).
 *
 * Do NOT reuse this for non-provider segments; use `SegmentSwitch` for those.
 */
export default function ProviderProfileSegment({
  options,
  selectedId,
  onSelect,
  ariaLabel,
  title,
  disabled = false,
  size = "fit",
  tone = "amber",
  className,
}: ProviderProfileSegmentProps) {
  const n = Math.max(1, options.length);
  const activeIndex = Math.max(
    0,
    options.findIndex((o) => o.id === selectedId),
  );
  const rootRef = useRef<HTMLDivElement>(null);
  const [thumb, setThumb] = useState({ left: 2, top: 2, width: 0, height: 0 });

  useLayoutEffect(() => {
    if (n <= 2) return;
    const root = rootRef.current;
    if (!root) return;
    const measure = () => {
      const btn = root.querySelector<HTMLElement>(
        `[data-seg-i="${activeIndex}"]`,
      );
      if (!btn) return;
      const left = btn.offsetLeft;
      const top = btn.offsetTop;
      const width = btn.offsetWidth;
      const height = btn.offsetHeight;
      setThumb((prev) =>
        prev.left === left && prev.top === top && prev.width === width && prev.height === height
          ? prev
          : { left, top, width, height },
      );
    };
    measure();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(measure);
      ro.observe(root);
      root.querySelectorAll("[data-seg-i]").forEach((el) => ro.observe(el));
      return () => ro.disconnect();
    }
    window.addEventListener("resize", measure);
    return () => {
      window.removeEventListener("resize", measure);
    };
  }, [activeIndex, n]);

  const sizeClass =
    size === "fit" ? "segment-switch--size-fit" : "segment-switch--size-compact";
  const toneClass =
    tone === "amber" ? "segment-switch--tone-amber" : "segment-switch--tone-accent";

  // One option is not a switch: render the selected plate, not a two-column
  // track with an empty half. Becomes a real segment as soon as a second
  // engine lands.
  if (n === 1) {
    const only = options[0];
    return (
      <div
        className={[
          "segment-switch",
          "segment-switch--single",
          sizeClass,
          toneClass,
          className ?? "",
        ]
          .filter(Boolean)
          .join(" ")}
        role="group"
        aria-label={ariaLabel}
        title={only?.title}
      >
        <span className="segment-switch__thumb" aria-hidden />
        <span className="segment-switch__option segment-switch__option--active">
          {only?.label}
        </span>
      </div>
    );
  }

  const rootClass = [
    "segment-switch",
    n > 2 ? "segment-switch--multi" : "",
    sizeClass,
    toneClass,
    disabled ? "segment-switch--disabled" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      ref={rootRef}
      className={rootClass}
      data-segment-switch
      data-active={n === 2 ? (activeIndex === 0 ? "left" : "right") : undefined}
      role="group"
      aria-label={ariaLabel}
      aria-disabled={disabled || undefined}
      title={title}
      style={
        {
          "--seg-thumb-left": `${thumb.left}px`,
          "--seg-thumb-top": `${thumb.top}px`,
          "--seg-thumb-width": `${thumb.width}px`,
          "--seg-thumb-height": `${thumb.height}px`,
        } as CSSProperties
      }
    >
      <span className="segment-switch__thumb" aria-hidden />
      {options.map((opt, i) => {
        const active = i === activeIndex;
        const optDisabled = disabled || opt.disabled;
        return (
          <button
            key={opt.id}
            type="button"
            data-seg-i={i}
            className={[
              "segment-switch__option",
              active ? "segment-switch__option--active" : "",
              opt.className ?? "",
            ]
              .filter(Boolean)
              .join(" ")}
            aria-pressed={active}
            disabled={optDisabled}
            title={opt.title}
            onClick={() => {
              if (optDisabled) return;
              onSelect(opt.id);
            }}
            {...(opt.dataAttrs ?? {})}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}
