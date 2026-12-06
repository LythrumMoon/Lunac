/**
 * Pinyin matching for the launcher (full pinyin, initials and fuzzy
 * subsequence over syllables).
 *
 * This mirrors the Rust implementation in `indexer/src/pinyin.rs` so the local
 * `filterLauncherResults` pass and the daemon's `/api/core/search` agree on
 * what a pinyin query means. The character table is generated data
 * (`pinyinTable.ts`); this file only contains the matching rules.
 */

import { PINYIN_TABLE } from "./pinyinTable";

let charToSyllable: Map<string, string> | null = null;

function table(): Map<string, string> {
  if (charToSyllable) {
    return charToSyllable;
  }
  const built = new Map<string, string>();
  for (const [syllable, chars] of Object.entries(PINYIN_TABLE)) {
    for (const ch of chars) {
      // First syllable wins: the table already contains one reading per char.
      if (!built.has(ch)) {
        built.set(ch, syllable);
      }
    }
  }
  charToSyllable = built;
  return built;
}

/** Pinyin syllables for the Chinese characters in `text`, in order. */
export function pinyinSyllables(text: string): string[] {
  const lookup = table();
  const out: string[] = [];
  for (const ch of text) {
    const syllable = lookup.get(ch);
    if (syllable) {
      out.push(syllable);
    }
  }
  return out;
}

/**
 * Full pinyin + initials tokens, matching the Rust `pinyin::tokens` contract:
 * no Chinese characters means no tokens, and the initials token is omitted
 * when it equals the full token.
 */
export function pinyinTokens(text: string): string[] {
  const syllables = pinyinSyllables(text);
  if (syllables.length === 0) {
    return [];
  }
  const full = syllables.join("");
  const initials = syllables.map((syllable) => syllable[0]).join("");
  return initials === full ? [full] : [full, initials];
}

function syllableSequenceMatches(syllables: string[], query: string): boolean {
  const q = query;
  const failed: boolean[][] = Array.from({ length: q.length + 1 }, () =>
    Array<boolean>(syllables.length + 1).fill(false),
  );
  const walk = (qi: number, si: number): boolean => {
    if (qi === q.length) {
      return true;
    }
    if (si === syllables.length) {
      return false;
    }
    if (failed[qi][si]) {
      return false;
    }
    // 1) Skip this syllable (fuzzy: the user omitted some characters).
    if (walk(qi, si + 1)) {
      return true;
    }
    // 2) Consume a prefix of this syllable.
    const syllable = syllables[si];
    const max = Math.min(syllable.length, q.length - qi);
    for (let len = 1; len <= max; len += 1) {
      if (syllable.slice(0, len) !== q.slice(qi, qi + len)) {
        break;
      }
      if (walk(qi + len, si + 1)) {
        return true;
      }
    }
    failed[qi][si] = true;
    return false;
  };
  return walk(0, 0);
}

/**
 * Fuzzy pinyin match: query must be ASCII letters of length >= 2; syllables
 * may be skipped and each syllable may be consumed by prefix only.
 */
export function pinyinFuzzyMatch(text: string, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q.length < 2 || !/^[a-z]+$/.test(q)) {
    return false;
  }
  if (pinyinTokens(text).some((token) => token.includes(q))) {
    return true;
  }
  return syllableSequenceMatches(pinyinSyllables(text), q);
}

/** True when `text` contains Chinese characters covered by the table. */
export function hasChinese(text: string): boolean {
  return pinyinSyllables(text).length > 0;
}
