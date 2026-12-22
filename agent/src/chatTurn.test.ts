import { describe, test, expect } from "vitest";
import { chatSystemPrompt, progressRelay } from "./chatTurn.js";
import { hookSettings } from "./principles.js";

describe("chatTurn config", () => {
  test("hook settings register a PreToolUse Bash matcher", () => {
    const s = JSON.parse(hookSettings());
    expect(s.hooks.PreToolUse[0].matcher).toBe("Bash");
    expect(s.hooks.PreToolUse[0].hooks[0].type).toBe("command");
  });
  test("the prompt gives full access, built-in judgment and the fixed floor", () => {
    const p = chatSystemPrompt();
    expect(p).toMatch(/full access/i);
    expect(p).toMatch(/ACT WITHOUT ASKING/);
    expect(p).toMatch(/REACH OUT FIRST/);
    expect(p).toMatch(/THE FIXED FLOOR/);
    expect(p).toMatch(/action block/i);
    expect(p).not.toMatch(/Action levels/);
  });
  test("a waiting item is approved with the exact JSON shown", () => {
    expect(chatSystemPrompt()).toContain("the exact JSON shown for it, unchanged");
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
