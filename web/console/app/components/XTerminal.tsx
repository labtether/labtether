"use client";

import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useCallback, useImperativeHandle, forwardRef } from "react";
import type { ITheme } from "@xterm/xterm";
import { labtetherTerminalTheme } from "./terminal/terminalLook";
import { createReplaySilencer } from "./terminal/replaySilencer";
import { isDeviceGone, terminalCloseFrom, type TerminalClose } from "./terminal/terminalClose";

export type XTerminalHandle = {
  /** Write data to the terminal display (does NOT send to remote) */
  write: (data: string) => void;
  /** Focus the terminal input */
  focus: () => void;
  /** Fit terminal to container size */
  fit: () => void;
  /** Search forward for query in scrollback */
  searchNext: (query: string, options?: { regex?: boolean; caseSensitive?: boolean }) => boolean;
  /** Search backward for query in scrollback */
  searchPrevious: (query: string, options?: { regex?: boolean; caseSensitive?: boolean }) => boolean;
  /** Clear active search highlighting */
  clearSearch: () => void;
  /** Send data to the remote WebSocket (as if the user typed it) */
  sendData: (data: string) => void;
  /** Copy current terminal selection to clipboard. */
  copySelection: () => Promise<TerminalClipboardActionResult>;
  /** Read clipboard text and send it to the remote terminal. */
  pasteFromClipboard: () => Promise<TerminalClipboardActionResult>;
  /** Select all terminal content. */
  selectAll: () => void;
  /** Clear terminal viewport and scrollback. */
  clearScrollback: () => void;
  /** Whether the terminal currently has a selection. */
  hasSelection: () => boolean;
};

export type TerminalClipboardActionResult =
  | { ok: true }
  | {
      ok: false;
      reason: "no-selection" | "permission-denied" | "unavailable" | "empty" | "disconnected";
    };

type XTerminalProps = {
  /** WebSocket URL to connect to for the SSH session */
  wsUrl: string | null;
  /** The line written when the stream closes, in the person's language. */
  endedText?: string;
  /** The line written instead when the stream closed because the device went away ("nas01 disconnected"). */
  deviceGoneText?: string;
  /** Called when the WebSocket connection opens */
  onConnected?: () => void;
  /** Called when the WebSocket connection closes: a finished shell is `clean`, a dropped connection is not. */
  onDisconnected?: (close: TerminalClose) => void;
  /** Called when the WebSocket encounters an error */
  onError?: (message: string) => void;
  /** Called when backend emits a connection status event. */
  onStreamStatus?: (status: TerminalStreamStatusEvent) => void;
  /** Called when backend signals shell readiness or first output arrives. */
  onStreamReady?: (message?: string) => void;
  /** Terminal color theme */
  theme?: ITheme;
  /** CSS font-family string */
  fontFamily?: string;
  /** Font size in pixels */
  fontSize?: number;
  /** Cursor style */
  cursorStyle?: "block" | "underline" | "bar";
  /** Whether cursor blinks */
  cursorBlink?: boolean;
  /** Scrollback buffer size in lines */
  scrollback?: number;
  /** Called when the user types data (for broadcast). Fires with the raw data string sent to the WebSocket. */
  onDataCapture?: (data: string) => void;
};

export type TerminalStreamStatusEvent = {
  lt_event?: string;
  type?: string;
  stage?: string;
  message?: string;
  attempt?: number;
  attempts?: number;
  elapsed_ms?: number;
};

/**
 * A terminal that opens or connects takes the keyboard, unless the person is busy elsewhere: typing in a field, or
 * in an open menu or dialog. (A connecting pane used to close the menu a person had just opened.)
 */
function focusUnlessBusy(term: { focus: () => void }, container: HTMLElement | null) {
  const active = document.activeElement;
  if (active instanceof HTMLElement && active !== document.body && !container?.contains(active)) {
    if (active.matches("input, textarea, select, [contenteditable='true']")) return;
    if (active.closest("[role='menu'], [role='dialog'], [role='listbox']")) return;
  }
  term.focus();
}

/** Without a theme from the caller, the 2.0 terminal colours. */
const defaultTheme: ITheme = labtetherTerminalTheme("dark");

/** The Hub upgrades a stream within seconds; a Proxmox shell can take up to ~25 s while it signs in first. */
const STREAM_OPEN_TIMEOUT_MS = 45_000;

const XTerminal = forwardRef<XTerminalHandle, XTerminalProps>(function XTerminal(
  {
    wsUrl,
    endedText,
    deviceGoneText,
    onConnected,
    onDisconnected,
    onError,
    onStreamStatus,
    onStreamReady,
    theme,
    fontFamily,
    fontSize,
    cursorStyle,
    cursorBlink,
    scrollback,
    onDataCapture,
  },
  ref
) {
  const containerRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<import("@xterm/xterm").Terminal | null>(null);
  const fitAddonRef = useRef<import("@xterm/addon-fit").FitAddon | null>(null);
  const searchAddonRef = useRef<import("@xterm/addon-search").SearchAddon | null>(null);
  const socketRef = useRef<WebSocket | null>(null);
  const disposablesRef = useRef<Array<{ dispose: () => void }>>([]);

  // Store callbacks in refs so the terminal effect never needs them as deps.
  // This prevents the terminal from being torn down on every parent re-render.
  const endedTextRef = useRef(endedText);
  endedTextRef.current = endedText;
  const deviceGoneTextRef = useRef(deviceGoneText);
  deviceGoneTextRef.current = deviceGoneText;
  const onConnectedRef = useRef(onConnected);
  const onDisconnectedRef = useRef(onDisconnected);
  const onErrorRef = useRef(onError);
  const onStreamStatusRef = useRef(onStreamStatus);
  const onStreamReadyRef = useRef(onStreamReady);
  const onDataCaptureRef = useRef(onDataCapture);
  onConnectedRef.current = onConnected;
  onDisconnectedRef.current = onDisconnected;
  onErrorRef.current = onError;
  onStreamStatusRef.current = onStreamStatus;
  onStreamReadyRef.current = onStreamReady;
  onDataCaptureRef.current = onDataCapture;

  // Expose imperative handle
  useImperativeHandle(ref, () => ({
    write(data: string) {
      termRef.current?.write(data);
    },
    focus() {
      termRef.current?.focus();
    },
    fit() {
      fitAddonRef.current?.fit();
    },
    searchNext(query: string, options?: { regex?: boolean; caseSensitive?: boolean }) {
      if (!searchAddonRef.current) return false;
      return searchAddonRef.current.findNext(query, {
        regex: options?.regex ?? false,
        caseSensitive: options?.caseSensitive ?? false,
      });
    },
    searchPrevious(query: string, options?: { regex?: boolean; caseSensitive?: boolean }) {
      if (!searchAddonRef.current) return false;
      return searchAddonRef.current.findPrevious(query, {
        regex: options?.regex ?? false,
        caseSensitive: options?.caseSensitive ?? false,
      });
    },
    clearSearch() {
      searchAddonRef.current?.clearDecorations();
    },
    sendData(data: string) {
      const socket = socketRef.current;
      if (socket && socket.readyState === WebSocket.OPEN) {
        socket.send(data);
        onDataCaptureRef.current?.(data);
      }
    },
    async copySelection() {
      const term = termRef.current;
      if (!term || !term.hasSelection()) return { ok: false, reason: "no-selection" };
      return writeClipboardText(term.getSelection());
    },
    async pasteFromClipboard() {
      const socket = socketRef.current;
      const term = termRef.current;
      if (!term || !socket || socket.readyState !== WebSocket.OPEN) return { ok: false, reason: "disconnected" };
      const clipboardRead = await readClipboardText();
      if (!clipboardRead.ok) return clipboardRead;
      const text = clipboardRead.text;
      if (!text) return { ok: false, reason: "empty" };
      if (socketRef.current !== socket || termRef.current !== term || socket.readyState !== WebSocket.OPEN) {
        return { ok: false, reason: "disconnected" };
      }
      // Let xterm normalize newlines and preserve the shell's bracketed-paste mode.
      term.paste(text);
      return { ok: true };
    },
    selectAll() {
      termRef.current?.selectAll();
      termRef.current?.focus();
    },
    clearScrollback() {
      termRef.current?.clear();
    },
    hasSelection() {
      return termRef.current?.hasSelection() ?? false;
    },
  }));

  // Live-update terminal options when props change (without recreating the terminal)
  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (theme) term.options.theme = theme;
  }, [theme]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (fontFamily !== undefined) term.options.fontFamily = fontFamily;
  }, [fontFamily]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (fontSize !== undefined) term.options.fontSize = fontSize;
    fitAddonRef.current?.fit();
  }, [fontSize]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (cursorStyle !== undefined) term.options.cursorStyle = cursorStyle;
  }, [cursorStyle]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (cursorBlink !== undefined) term.options.cursorBlink = cursorBlink;
  }, [cursorBlink]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if (scrollback !== undefined) term.options.scrollback = scrollback;
  }, [scrollback]);

  const cleanup = useCallback(() => {
    const socket = socketRef.current;
    if (socket) {
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) {
        socket.close();
      }
      socketRef.current = null;
    }
    for (const d of disposablesRef.current) {
      d.dispose();
    }
    disposablesRef.current = [];
    if (termRef.current) {
      termRef.current.dispose();
      termRef.current = null;
    }
    fitAddonRef.current = null;
    searchAddonRef.current = null;
  }, []);

  useEffect(() => {
    if (!containerRef.current) return;

    let cancelled = false;

    const init = async () => {
      const { Terminal } = await import("@xterm/xterm");
      const { FitAddon } = await import("@xterm/addon-fit");
      const { WebLinksAddon } = await import("@xterm/addon-web-links");
      const { SearchAddon } = await import("@xterm/addon-search");
      const { Unicode11Addon } = await import("@xterm/addon-unicode11");

      if (cancelled || !containerRef.current) return;

      const term = new Terminal({
        cursorBlink: cursorBlink ?? true,
        cursorStyle: cursorStyle ?? "block",
        fontSize: fontSize ?? 13,
        fontFamily: fontFamily ?? '"JetBrains Mono", "SF Mono", Menlo, Monaco, Consolas, monospace',
        theme: theme ?? defaultTheme,
        scrollback: scrollback ?? 5000,
        convertEol: false,
        allowProposedApi: true,
      });

      const fitAddon = new FitAddon();
      const searchAddon = new SearchAddon();
      const unicode11Addon = new Unicode11Addon();

      term.loadAddon(fitAddon);
      term.loadAddon(new WebLinksAddon());
      term.loadAddon(searchAddon);
      term.loadAddon(unicode11Addon);

      term.unicode.activeVersion = "11";
      const history = createReplaySilencer(term);
      disposablesRef.current.push(history);

      term.open(containerRef.current);
      fitAddon.fit();
      focusUnlessBusy(term, containerRef.current);

      termRef.current = term;
      fitAddonRef.current = fitAddon;
      searchAddonRef.current = searchAddon;

      // Handle resize events
      const resizeObserver = new ResizeObserver(() => {
        if (fitAddonRef.current) {
          try {
            fitAddonRef.current.fit();
          } catch {
            // ignore resize errors during teardown
          }
        }
      });
      resizeObserver.observe(containerRef.current);
      disposablesRef.current.push({ dispose: () => resizeObserver.disconnect() });

      // Connect WebSocket if URL provided
      if (wsUrl) {
        connectWebSocket(term, wsUrl, history.write);
      }

      const clickFocus = () => term.focus();
      containerRef.current.addEventListener("mousedown", clickFocus);
      disposablesRef.current.push({
        dispose: () => containerRef.current?.removeEventListener("mousedown", clickFocus),
      });
    };

    const connectWebSocket = (term: import("@xterm/xterm").Terminal, url: string, writeHistory: (data: string | Uint8Array) => void) => {
      const socket = new WebSocket(url);
      socketRef.current = socket;
      let streamReadySignaled = false;
      // The Hub's terminal stream sends status events, then the session's earlier history, then "ready". Old queries
      // in that history get no answer. Streams without status events (a Portainer shell) are live from the start.
      let live = true;
      const writeOutput = (data: string | Uint8Array) => (live ? term.write(data) : writeHistory(data));

      const markStreamReady = (message?: string) => {
        if (streamReadySignaled) return;
        streamReadySignaled = true;
        onStreamReadyRef.current?.(message);
      };

      socket.binaryType = "arraybuffer";

      // An upgrade nobody answers (a hung proxy or Hub) would leave the page opening the stream forever. Closing a
      // socket that is still connecting fails it, so the usual error and close handlers show the error and Try again.
      const openTimer = setTimeout(() => {
        if (socket.readyState === WebSocket.CONNECTING) socket.close();
      }, STREAM_OPEN_TIMEOUT_MS);
      disposablesRef.current.push({ dispose: () => clearTimeout(openTimer) });

      socket.onopen = () => {
        clearTimeout(openTimer);
        if (cancelled) return;
        onConnectedRef.current?.();
        focusUnlessBusy(term, containerRef.current);

        // Send initial terminal size
        const dims = fitAddonRef.current?.proposeDimensions();
        if (dims) {
          socket.send(JSON.stringify({ type: "resize", cols: dims.cols, rows: dims.rows }));
        }
      };

      socket.onmessage = (event) => {
        if (cancelled) return;
        if (event.data instanceof ArrayBuffer) {
          markStreamReady();
          writeOutput(new Uint8Array(event.data));
        } else if (typeof event.data === "string") {
          const payload = parseTerminalStreamEvent(event.data);
          if (
            payload
            && payload.lt_event === "terminal"
            && typeof payload.type === "string"
          ) {
            const typeLabel = payload.type.trim().toLowerCase();
            if (typeLabel === "status") {
              if (!streamReadySignaled) live = false;
              onStreamStatusRef.current?.(payload);
              return;
            }
            if (typeLabel === "ready") {
              live = true;
              onStreamStatusRef.current?.(payload);
              markStreamReady(payload.message);
              return;
            }
            if (typeLabel === "error") {
              const message = payload.message?.trim() || "Terminal connection error";
              onStreamStatusRef.current?.(payload);
              onErrorRef.current?.(message);
              return;
            }
          }
          markStreamReady();
          writeOutput(event.data);
        }
      };

      socket.onerror = () => {
        if (cancelled) return;
        onErrorRef.current?.("Terminal connection error");
      };

      socket.onclose = (event) => {
        clearTimeout(openTimer);
        if (cancelled) return;
        socketRef.current = null;
        const close = terminalCloseFrom(event);
        onDisconnectedRef.current?.(close);
        // A stream that never reached a shell has no session to end; the pane says what went wrong.
        if (!streamReadySignaled) return;
        const line = (isDeviceGone(close) && deviceGoneTextRef.current) || endedTextRef.current || "Session ended";
        term.write(`\r\n\x1b[90m--- ${line} ---\x1b[0m\r\n`);
      };

      // Forward terminal input to WebSocket
      const dataDisposable = term.onData((data) => {
        if (socket.readyState === WebSocket.OPEN) {
          socket.send(data);
          onDataCaptureRef.current?.(data);
        }
      });
      disposablesRef.current.push(dataDisposable);

      // Forward binary input (for special keys)
      const binaryDisposable = term.onBinary((data) => {
        if (socket.readyState === WebSocket.OPEN) {
          const buffer = new Uint8Array(data.length);
          for (let i = 0; i < data.length; i++) {
            buffer[i] = data.charCodeAt(i) & 0xff;
          }
          socket.send(buffer.buffer);
        }
      });
      disposablesRef.current.push(binaryDisposable);

      // Forward resize events to backend
      const resizeDisposable = term.onResize(({ cols, rows }) => {
        if (socket.readyState === WebSocket.OPEN) {
          socket.send(JSON.stringify({ type: "resize", cols, rows }));
        }
      });
      disposablesRef.current.push(resizeDisposable);
    };

    void init();

    return () => {
      cancelled = true;
      cleanup();
    };
    // Terminal config props (cursorBlink, fontSize, etc.) are intentionally
    // captured at mount time only — they are live-patched by separate effects
    // above. Only wsUrl and cleanup trigger a full teardown/rebuild.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wsUrl, cleanup]);

  return <div ref={containerRef} className="xtermContainer" />;
});

function parseTerminalStreamEvent(payload: string): TerminalStreamStatusEvent | null {
  const trimmed = payload.trim();
  if (!trimmed || trimmed[0] !== "{") {
    return null;
  }
  try {
    const parsed = JSON.parse(trimmed) as TerminalStreamStatusEvent;
    if (!parsed || typeof parsed !== "object") {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

export default XTerminal;

function classifyClipboardError(error: unknown): "permission-denied" | "unavailable" {
  if (typeof DOMException !== "undefined" && error instanceof DOMException) {
    if (error.name === "NotAllowedError" || error.name === "SecurityError") {
      return "permission-denied";
    }
  }
  if (error instanceof Error) {
    const message = error.message.toLowerCase();
    if (message.includes("permission") || message.includes("denied") || message.includes("notallowed")) {
      return "permission-denied";
    }
  }
  return "unavailable";
}

async function readClipboardText(): Promise<
  | { ok: true; text: string }
  | { ok: false; reason: "permission-denied" | "unavailable" }
> {
  if (typeof navigator === "undefined" || !navigator.clipboard?.readText) {
    return { ok: false, reason: "unavailable" };
  }
  try {
    return { ok: true, text: await navigator.clipboard.readText() };
  } catch (error) {
    return { ok: false, reason: classifyClipboardError(error) };
  }
}

async function writeClipboardText(text: string): Promise<TerminalClipboardActionResult> {
  if (!text) return { ok: false, reason: "empty" };
  let fallbackReason: "permission-denied" | "unavailable" = "unavailable";
  try {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return { ok: true };
    }
  } catch (error) {
    fallbackReason = classifyClipboardError(error);
  }

  try {
    if (typeof document === "undefined") {
      return { ok: false, reason: fallbackReason };
    }
    // select() moves the focus to the helper; give it back, or typing stops reaching the shell after a copy.
    const focused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.setAttribute("readonly", "true");
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    textarea.style.pointerEvents = "none";
    document.body.appendChild(textarea);
    textarea.select();
    const copied = document.execCommand("copy");
    document.body.removeChild(textarea);
    focused?.focus({ preventScroll: true });
    return copied ? { ok: true } : { ok: false, reason: fallbackReason };
  } catch {
    return { ok: false, reason: fallbackReason };
  }
}
