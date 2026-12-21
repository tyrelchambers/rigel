import { describe, test, expect } from "vitest";
import { chatSystemPrompt, chatHookSettings, progressRelay } from "./chatTurn.js";

describe("chatTurn config", () => {
  test("hook settings register a PreToolUse Bash matcher", () => {
    const s = JSON.parse(chatHookSettings());
    expect(s.hooks.PreToolUse[0].matcher).toBe("Bash");
    expect(s.hooks.PreToolUse[0].hooks[0].type).toBe("command");
  });
  test("system prompt tells the model it can act and must confirm destructive", () => {
    const p = chatSystemPrompt();
    expect(p).toMatch(/reversible/i);
    expect(p).toMatch(/destructive/i);
    expect(p).toMatch(/action block/i);
  });
  test("system prompt approves a queued item with the exact JSON shown, not a command", () => {
    const p = chatSystemPrompt();
    expect(p).toContain("the exact JSON shown for that item, unchanged");
    expect(p).not.toMatch(/shown kubectl args as kind:"command"/);
  });
});

describe("progressRelay", () => {
  test("drops blanks, repeats and action fences, and stops at the cap", () => {
    const sent: string[] = [];
    const relay = progressRelay((t) => sent.push(t), 3);
    relay("Checking the api pods.");
    relay("Checking the api pods.");
    relay("   ");
    relay('Deleting it.\n```action\n{"kind":"command","label":"x","args":["delete","pod","a"]}\n```');
    relay("Third.");
    relay("Fourth.");
    expect(sent).toEqual(["Checking the api pods.", "Deleting it.", "Third."]);
  });
});

describe("chat prompt", () => {
  test("names the network tools and asks for a first line before long work", () => {
    const p = chatSystemPrompt();
    expect(p).toMatch(/curl, dig, nslookup and openssl/);
    expect(p).toMatch(/first say in one short line what you're checking/);
  });
});
