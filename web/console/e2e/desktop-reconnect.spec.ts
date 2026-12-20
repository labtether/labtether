import { expect, test } from "@playwright/test";
import { installDesktopApiMocks } from "./helpers/desktopApiMocks";
import { installDesktopBrowserMocks } from "./helpers/desktopBrowserMocks";

test("desktop relay-backed WebRTC falls back to VNC and recovers back to WebRTC", async ({
  page,
}) => {
  const sessionRequests: Array<Record<string, unknown>> = [];
  await installDesktopBrowserMocks(page, {
    accelerateReconnectTimers: true,
    webrtcStatsProfile: "fair",
    webrtcRouteType: "relay",
  });
  await installDesktopApiMocks(page, { sessionRequests });

  await page.goto("/nodes/agent-host-1?panel=desktop");
  await page.getByRole("combobox", { name: "Protocol" }).selectOption("webrtc");
  await page.getByRole("button", { name: "Connect", exact: true }).click();

  await expect
    .poll(() => sessionRequests.at(0)?.protocol ?? null)
    .toBe("webrtc");
  await expect(page.getByText("webrtc relay")).toBeVisible();

  await expect
    .poll(() => sessionRequests.some((entry) => entry.protocol === "vnc"))
    .toBe(true);

  await page.evaluate(() => {
    const win = window as unknown as {
      __desktopAudit: {
        webrtcStatsProfile: "good" | "fair" | "poor";
        webrtcRouteType: "direct" | "reflexive" | "relay";
      };
    };
    win.__desktopAudit.webrtcStatsProfile = "good";
    win.__desktopAudit.webrtcRouteType = "direct";
  });

  await expect
    .poll(
      () => sessionRequests.filter((entry) => entry.protocol === "webrtc").length,
    )
    .toBe(2);
});

test("desktop VNC reconnect now preserves the chosen monitor and clears the queued retry", async ({
  page,
}) => {
  const sessionRequests: Array<Record<string, unknown>> = [];
  await page.addInitScript(() => {
    // Observe the real 1s auto-reconnect timer without accelerating it, so
    // "Disconnect" and "Reconnect now" never race a 20ms timeout.
    const nativeSetTimeout = window.setTimeout.bind(window);
    const nativeClearTimeout = window.clearTimeout.bind(window);
    const state = { scheduled: 0, fired: 0, pending: [] as number[] };
    (window as unknown as { __reconnectTimerSpy: typeof state }).__reconnectTimerSpy = state;

    window.setTimeout = ((handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
      if (timeout === 1000 && typeof handler === "function") {
        state.scheduled += 1;
        let timerId = 0;
        timerId = nativeSetTimeout(() => {
          state.fired += 1;
          state.pending = state.pending.filter((id) => id !== timerId);
          (handler as (...cbArgs: unknown[]) => void)(...args);
        }, timeout);
        state.pending.push(timerId);
        return timerId;
      }
      return nativeSetTimeout(handler, timeout, ...args);
    }) as typeof window.setTimeout;

    window.clearTimeout = ((id?: number) => {
      if (typeof id === "number") {
        state.pending = state.pending.filter((pendingId) => pendingId !== id);
      }
      nativeClearTimeout(id);
    }) as typeof window.clearTimeout;
  });
  await installDesktopBrowserMocks(page, {
    vncDisconnects: [
      {
        afterMs: 300,
        clean: false,
        reason: "network interrupted",
      },
    ],
  });
  await installDesktopApiMocks(page, { sessionRequests });

  await page.goto("/nodes/agent-host-1?panel=desktop");

  const selectors = page.locator("main select");
  await selectors.nth(1).selectOption("vnc");
  await selectors.nth(2).selectOption("Display 2");
  await page.getByRole("button", { name: "Connect", exact: true }).click();

  await expect
    .poll(() => sessionRequests.at(0) ?? null)
    .toMatchObject({
      protocol: "vnc",
      display: "Display 2",
    });
  await expect(page.getByTitle("Disconnect")).toBeVisible();
  await expect(page.getByText("Reconnecting · attempt 1 of 5")).toBeVisible();
  const readTimerState = () =>
    page.evaluate(() => {
      const state = (
        window as unknown as {
          __reconnectTimerSpy?: { scheduled: number; fired: number; pending: number[] };
        }
      ).__reconnectTimerSpy;
      return state
        ? { scheduled: state.scheduled, fired: state.fired, pendingCount: state.pending.length }
        : null;
    });
  await expect.poll(readTimerState).toEqual({ scheduled: 1, fired: 0, pendingCount: 1 });

  await page.getByRole("button", { name: "Reconnect now" }).click();

  await expect
    .poll(() => sessionRequests.length)
    .toBe(2);
  await expect(sessionRequests[1]).toMatchObject({
    target: "agent-host-1",
    protocol: "vnc",
    display: "Display 2",
    record: false,
  });
  await expect(page.getByText("Reconnecting · attempt 1 of 5")).toHaveCount(0);
  await expect(page.getByTitle("Disconnect")).toBeVisible();

  await expect.poll(readTimerState).toEqual({ scheduled: 1, fired: 0, pendingCount: 0 });
  expect(sessionRequests).toHaveLength(2);
});

test("desktop VNC audio unavailable state clears after reconnect recovery", async ({
  page,
}) => {
  const sessionRequests: Array<Record<string, unknown>> = [];
  await installDesktopBrowserMocks(page, {
    audioBehaviors: [
      {
        state: "unavailable",
        error: "Desktop audio unavailable.",
      },
      {
        state: "started",
      },
    ],
  });
  await installDesktopApiMocks(page, { sessionRequests });

  await page.goto("/nodes/agent-host-1?panel=desktop");

  const selectors = page.locator("main select");
  await selectors.nth(1).selectOption("vnc");
  await page.getByRole("button", { name: "Connect", exact: true }).click();

  await expect
    .poll(() => sessionRequests.at(0)?.protocol ?? null)
    .toBe("vnc");
  await expect(page.getByTitle("Disconnect")).toBeVisible();
  await page.getByRole("button", { name: "More", exact: true }).click();
  await expect(page.getByRole("menuitemcheckbox", { name: "Sound unavailable" })).toBeDisabled();
  await expect(page.getByLabel("Volume")).toHaveCount(0);
  await page.keyboard.press("Escape");

  await page.getByTitle("Disconnect").click();
  await expect(page.getByRole("button", { name: "Connect", exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Connect", exact: true }).click();
  await expect.poll(() => sessionRequests.length).toBe(2);
  await expect(page.getByTitle("Disconnect")).toBeVisible();
  await page.getByRole("button", { name: "More", exact: true }).click();
  await expect(page.getByRole("menuitemcheckbox", { name: "Sound unavailable" })).toHaveCount(0);
  await expect(page.getByRole("menuitemcheckbox", { name: "Sound", exact: true })).toBeVisible();
  await expect(page.getByLabel("Volume")).toBeVisible();
});

test("desktop VNC reconnect exhaustion surfaces Try again and can recover", async ({
  page,
}) => {
  const sessionRequests: Array<Record<string, unknown>> = [];
  await installDesktopBrowserMocks(page, {
    accelerateReconnectTimers: true,
    vncDisconnects: [
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
      },
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
        beforeConnect: true,
      },
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
        beforeConnect: true,
      },
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
        beforeConnect: true,
      },
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
        beforeConnect: true,
      },
      {
        afterMs: 20,
        clean: false,
        reason: "upstream reset",
        beforeConnect: true,
      },
    ],
  });
  await installDesktopApiMocks(page, { sessionRequests });

  await page.goto("/nodes/agent-host-1?panel=desktop");

  const selectors = page.locator("main select");
  await selectors.nth(1).selectOption("vnc");
  await page.getByRole("button", { name: "Connect", exact: true }).click();

  await expect
    .poll(() => sessionRequests.length)
    .toBe(6);
  await expect(page.getByText("Connection lost after 5 attempts", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Try again" })).toBeVisible();

  await page.getByRole("button", { name: "Try again" }).click();
  await expect
    .poll(() => sessionRequests.length)
    .toBe(7);
  await expect(page.getByTitle("Disconnect")).toBeVisible();
  await expect(page.getByRole("button", { name: "Try again" })).toHaveCount(0);
});
