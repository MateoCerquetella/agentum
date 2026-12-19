import { afterEach, expect, test } from "bun:test";
import { Window } from "happy-dom";

const source = await Bun.file(new URL("../src/browser.js", import.meta.url)).text();
const origin = "https://agentum.example";
const launchPath = "/api/floatnote/launch";
let window;

afterEach(async () => {
  await window?.happyDOM.close();
});

async function openDesktop(statusCode, body) {
  window = new Window({
    url: `${origin}/notes?quick=1`,
    settings: {
      enableJavaScriptEvaluation: true,
      suppressInsecureJavaScriptEnvironmentWarning: true,
    },
  });
  const requests = [];
  window.fetch = async (path, options) => {
    requests.push([options.method, path]);
    return window.Response.json(body, { status: statusCode });
  };
  window.eval(source);
  const panel = window.document.createElement("agentum-floatnote-panel");
  window.document.body.append(panel);
  await Bun.sleep(0);
  const link = [...panel.querySelectorAll("a")].find((item) => item.textContent === "Open desktop app");
  panel.addEventListener("click", (event) => event.preventDefault());
  link.click();
  return { panel, link, requests };
}

async function expectStatus(panel, message) {
  const status = panel.querySelector('[role="status"]');
  for (let attempt = 0; attempt < 100 && status.textContent !== message; attempt++) {
    await Bun.sleep(10);
  }
  expect(status.textContent).toBe(message);
}

test("desktop launch passes the ticket and leaves the editor unmounted after acknowledgment", async () => {
  const { panel, link, requests } = await openDesktop(200, { opened: true });

  const url = new URL(link.href);
  const ticket = url.searchParams.get("ticket");
  expect(url.protocol).toBe("agentum-notes:");
  expect(url.host).toBe("open");
  expect(url.searchParams.get("origin")).toBe(origin);
  expect(ticket).toMatch(/^[0-9a-f]{32}$/);
  expect(panel.querySelector("agentum-floatnote")).toBeNull();
  await expectStatus(panel, "Opened Agentum Notes on this machine.");
  expect(requests).toEqual([["GET", `${launchPath}/${ticket}`]]);
  expect(panel.querySelector("agentum-floatnote")).toBeNull();
});

test("failed acknowledgment leaves the quick panel available without opening it", async () => {
  const { panel } = await openDesktop(404, { error: "Launch ticket expired" });

  await expectStatus(panel, "Desktop launch could not be confirmed. You can use the quick panel.");
  expect(panel.querySelector("button").textContent).toBe("Use quick panel");
  expect(panel.querySelector("agentum-floatnote")).toBeNull();
});

test("each click gets a fresh ticket without waiting for a hub request", async () => {
  const { panel, link, requests } = await openDesktop(200, { opened: true });
  const first = new URL(link.href).searchParams.get("ticket");
  link.click();
  const second = new URL(link.href).searchParams.get("ticket");
  expect(second).toMatch(/^[0-9a-f]{32}$/);
  expect(second).not.toBe(first);
  expect(requests).toEqual([]);
  await expectStatus(panel, "Opened Agentum Notes on this machine.");
  expect(requests).toEqual([["GET", `${launchPath}/${second}`]]);
});
