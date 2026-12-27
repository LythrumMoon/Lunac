/**
 * Walkie-Talkie Voice Button (按住说话 · 语音对讲模式).
 *
 * Minimal linear SVG microphone control inside the chat composer toolbar.
 * Uses Web Speech Recognition (`zh-CN`) when available to transcribe directly
 * into the composer, with clear live listening feedback and zero Emoji.
 */

import { useCallback, useRef, useState } from "react";

export interface WalkieTalkieButtonProps {
  onTranscript: (text: string) => void;
  disabled?: boolean;
  /** Compact linear-icon-only mode for the composer send row. */
  iconOnly?: boolean;
}

interface SpeechRecognitionLike {
  lang: string;
  continuous: boolean;
  interimResults: boolean;
  onresult: ((ev: { results: ArrayLike<ArrayLike<{ transcript: string }>> }) => void) | null;
  onerror: ((ev: { error?: string }) => void) | null;
  onend: (() => void) | null;
  start: () => void;
  stop: () => void;
}

function createRecognition(): SpeechRecognitionLike | null {
  const win = window as unknown as {
    SpeechRecognition?: new () => SpeechRecognitionLike;
    webkitSpeechRecognition?: new () => SpeechRecognitionLike;
  };
  const Ctor = win.SpeechRecognition || win.webkitSpeechRecognition;
  if (!Ctor) return null;
  const rec = new Ctor();
  rec.lang = "zh-CN";
  rec.continuous = false;
  rec.interimResults = false;
  return rec;
}

export function WalkieTalkieButton({
  onTranscript,
  disabled = false,
  iconOnly = false,
}: WalkieTalkieButtonProps) {
  const [listening, setListening] = useState(false);
  const [hint, setHint] = useState("");
  const recRef = useRef<SpeechRecognitionLike | null>(null);
  const hintTimer = useRef<number | null>(null);

  const flashHint = useCallback((msg: string) => {
    setHint(msg);
    if (hintTimer.current !== null) window.clearTimeout(hintTimer.current);
    hintTimer.current = window.setTimeout(() => {
      setHint("");
      hintTimer.current = null;
    }, 2400);
  }, []);

  const toggle = useCallback(() => {
    if (disabled) return;
    if (listening && recRef.current) {
      recRef.current.stop();
      setListening(false);
      return;
    }
    const rec = createRecognition();
    if (!rec) {
      flashHint("当前环境暂不支持实时语音转写");
      return;
    }
    recRef.current = rec;
    rec.onresult = (ev) => {
      const chunks: string[] = [];
      for (let i = 0; i < ev.results.length; i += 1) {
        const piece = ev.results[i]?.[0]?.transcript?.trim();
        if (piece) chunks.push(piece);
      }
      const joined = chunks.join(" ").trim();
      if (joined) {
        onTranscript(joined);
        flashHint("已转写填入");
      }
    };
    rec.onerror = () => {
      setListening(false);
      flashHint("语音识别未捕获到内容");
    };
    rec.onend = () => {
      setListening(false);
      recRef.current = null;
    };
    try {
      setListening(true);
      rec.start();
    } catch {
      setListening(false);
      flashHint("无法启动麦克风");
    }
  }, [disabled, flashHint, listening, onTranscript]);

  return (
    <span className="lunac-walkie">
      <button
        type="button"
        className={
          iconOnly
            ? "lunac-input-card__icon-button lunac-walkie__btn"
            : "lunac-desktop-chips__btn lunac-walkie__btn"
        }
        data-listening={listening ? "true" : "false"}
        aria-pressed={listening}
        aria-label={listening ? "停止语音输入" : "语音对讲输入"}
        title={listening ? "点击停止聆听" : "语音对讲输入（中文转写）"}
        disabled={disabled}
        onClick={toggle}
      >
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <rect x="9" y="2" width="6" height="12" rx="3" />
          <path d="M5 10a7 7 0 0 0 14 0" />
          <path d="M12 17v5" />
          <path d="M8 22h8" />
        </svg>
        {iconOnly ? null : <span>{listening ? "聆听中…" : "语音"}</span>}
      </button>
      {hint ? (
        <span className="lunac-desktop-chips__notice" role="status">
          {hint}
        </span>
      ) : null}
    </span>
  );
}
