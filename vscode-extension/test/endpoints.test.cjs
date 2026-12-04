// Endpoint builders must match the desktop host
// (`app-flutter/rust/src/agent.rs::agent_endpoint`). A mismatch sends the
// agent to a nonexistent route (e.g. `/v1/anthropic/v1/messages`).
//
// Run with: npm test   (compiles src -> out, then node --test)
const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");

const e = require(path.join(__dirname, "..", "out", "endpoints.js"));

test("agent base matches the desktop host rule", () => {
  assert.equal(
    e.agentBaseUrl("deepseek", "https://api.deepseek.com"),
    "https://api.deepseek.com/anthropic",
  );
  // Defaults ending in /v1 must not become /v1/anthropic.
  assert.equal(
    e.agentBaseUrl("moonshot", "https://api.moonshot.cn/v1"),
    "https://api.moonshot.cn/anthropic",
  );
  assert.equal(
    e.agentBaseUrl(
      "qwen",
      "https://dashscope.aliyuncs.com/compatible-mode/v1/",
    ),
    "https://dashscope.aliyuncs.com/compatible-mode/anthropic",
  );
  assert.equal(
    e.agentBaseUrl("anthropic", "https://api.anthropic.com/"),
    "https://api.anthropic.com",
  );
  assert.equal(
    e.agentBaseUrl("custom", "https://x.test/v1"),
    "https://x.test/anthropic",
  );
  // Never strip a /v1 when that would leave no origin.
  assert.equal(e.agentBaseUrl("custom", "v1"), "v1/anthropic");
});

test("Messages API URL never doubles /v1", () => {
  assert.equal(
    e.anthropicMessagesUrl("https://api.anthropic.com"),
    "https://api.anthropic.com/v1/messages",
  );
  assert.equal(
    e.anthropicMessagesUrl("https://api.anthropic.com/v1"),
    "https://api.anthropic.com/v1/messages",
  );
  assert.equal(
    e.anthropicMessagesUrl("https://x.test/v1/"),
    "https://x.test/v1/messages",
  );
});

test("Chat Completions URL keeps version segments", () => {
  assert.equal(
    e.openAiChatCompletionsUrl("https://api.openai.com"),
    "https://api.openai.com/v1/chat/completions",
  );
  assert.equal(
    e.openAiChatCompletionsUrl("https://api.openai.com/v1"),
    "https://api.openai.com/v1/chat/completions",
  );
  assert.equal(
    e.openAiChatCompletionsUrl("https://x.test/v4"),
    "https://x.test/v4/chat/completions",
  );
  assert.equal(
    e.openAiChatCompletionsUrl("https://x.test/v1/chat/completions"),
    "https://x.test/v1/chat/completions",
  );
});
