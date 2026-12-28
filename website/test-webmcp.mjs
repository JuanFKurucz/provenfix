// Run with: node --test website/test-webmcp.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const code = readFileSync(new URL("pages/assets/webmcp.js", import.meta.url), "utf8");
const docs = [
  { location: "guide/install/", title: "Install", text: "<p>Use <code>cargo</code> &amp; Rust.</p>" },
  { location: "guide/pre-commit/#hook", title: "The hook", text: "<p>Install it with <code>&lt;name&gt;</code>.</p>" },
];

function load(browser) {
  const asked = [];
  const document = { currentScript: { src: "https://example.com/provenfix/assets/webmcp.js" }, ...browser.document };
  const fetch = async (url) => (asked.push(url.href), { ok: true, json: async () => ({ docs }) });
  runInNewContext(code, { window: browser, document, fetch, URL, TypeError });
  return asked;
}

test("the docs have one search tool that reads only their own index", async () => {
  const tools = [];
  const older = [];
  const toolManager = { registerTool: async (tool) => tools.push(tool) };
  const modelContext = { registerTool: (tool) => older.push(tool) };
  const asked = load({ toolManager, document: { modelContext } });
  assert.deepEqual([tools.length, older.length, asked.length], [1, 0, 0]);

  const search = async (query) => JSON.parse(JSON.stringify(await tools[0].execute({ query }))).results;
  assert.deepEqual(await search("INSTALL"), [
    { title: "Install", url: "https://example.com/provenfix/guide/install/", text: "Use cargo & Rust." },
    { title: "The hook", url: "https://example.com/provenfix/guide/pre-commit/#hook", text: "Install it with <name>." },
  ]);
  assert.deepEqual(await search("install xyzzy"), []);
  assert.deepEqual(new Set(asked), new Set(["https://example.com/provenfix/search/search_index.json"]));

  const before = asked.length;
  assert.deepEqual(await search(" "), []);
  await assert.rejects(search("a".repeat(101)), TypeError);
  assert.equal(asked.length, before);

  load({ document: { modelContext } });
  assert.deepEqual([older.length, older[0].name], [1, tools[0].name]);
  assert.deepEqual(load({}), []);
});
