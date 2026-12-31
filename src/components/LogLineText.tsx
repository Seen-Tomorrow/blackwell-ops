import { memo, useMemo } from "react";
import AnsiText from "./AnsiText";
import { parseLogSearchTerms } from "../lib/logSearch";
import {
  overlayLogHighlights,
  parseLlamaLogLine,
  stripAllAnsi,
} from "../lib/llamaLogFormat";
import type { LogToken, LogTokenKind, ParsedLogLine } from "../lib/llamaLogFormat";
import styles from "./LogLineText.module.css";

const TOKEN_CLASS: Record<Exclude<LogTokenKind, "plain">, string> = {
  ts: styles.ts,
  "lvl-info": styles.lvlInfo,
  "lvl-warn": styles.lvlWarn,
  "lvl-error": styles.lvlError,
  "cat-srv": styles.catSrv,
  "cat-slot": styles.catSlot,
  "cat-timing": styles.catTiming,
  "cat-sched": styles.catSched,
  "cat-spec": styles.catSpec,
  "cat-loader": styles.catLoader,
  punct: styles.punct,
  key: styles.key,
  val: styles.val,
  "val-mem": styles.valMem,
  "val-speed": styles.valSpeed,
  "val-time": styles.valTime,
  "val-path": styles.valPath,
};

interface LogLineTextProps {
  text: string;
  highlightQuery?: string;
  ansiEnabled?: boolean;
  parsed?: ParsedLogLine;
}

/** Log line with structured llama.cpp styling, optional ANSI passthrough, and dominant search hits. */
export default memo(function LogLineText({
  text,
  highlightQuery,
  ansiEnabled = true,
  parsed,
}: LogLineTextProps) {
  const hasAnsi = text.includes("\x1b");
  const terms = useMemo(
    () => parseLogSearchTerms(highlightQuery ?? ""),
    [highlightQuery],
  );
  const useAnsiPassthrough = ansiEnabled && hasAnsi && terms.length === 0;

  const plainText = useMemo(
    () => (useAnsiPassthrough || !hasAnsi ? text : stripAllAnsi(text)),
    [text, hasAnsi, useAnsiPassthrough],
  );

  const tokens = useMemo<readonly LogToken[]>(() => {
    if (useAnsiPassthrough) return [];
    if (!ansiEnabled) return [{ kind: "plain", text: plainText }];
    return parsed?.tokens ?? parseLlamaLogLine(plainText).tokens;
  }, [useAnsiPassthrough, ansiEnabled, parsed, plainText]);

  const segments = useMemo(() => {
    if (useAnsiPassthrough || terms.length === 0) return null;
    return overlayLogHighlights(tokens, plainText, terms);
  }, [useAnsiPassthrough, tokens, plainText, terms]);

  if (useAnsiPassthrough) {
    return <AnsiText text={text} />;
  }

  if (segments) {
    return (
      <span className={styles.inlineText}>
        {segments.map((seg, i) => {
          if (seg.isHit) {
            return (
              <mark key={i} data-log-search-hit className={styles.hit}>
                {seg.text}
              </mark>
            );
          }
          if (seg.kind === "plain") return seg.text;
          return (
            <span key={i} className={TOKEN_CLASS[seg.kind]}>
              {seg.text}
            </span>
          );
        })}
      </span>
    );
  }

  return (
    <span className={styles.inlineText}>
      {tokens.map((tok, i) =>
        tok.kind === "plain" ? (
          tok.text
        ) : (
          <span key={i} className={TOKEN_CLASS[tok.kind]}>
            {tok.text}
          </span>
        ),
      )}
    </span>
  );
});
