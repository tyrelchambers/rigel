import { test, expect, describe } from "vitest";
import { agentModels, parseOpencodeModels } from "./agentModels";

// ---------------------------------------------------------------------------
// parseOpencodeModels — pure parser (no spawn; `opencode models` only lists)
// ---------------------------------------------------------------------------
describe("parseOpencodeModels", () => {
  test("keeps provider/model lines, drops blanks + junk, dedupes + sorts", () => {
    const stdout = [
      "anthropic/claude-sonnet-4",
      "openai/gpt-5",
      "", // blank
      "  ", // whitespace-only
      "Available models:", // header with a space → dropped
      "anthropic/claude-sonnet-4", // duplicate
      "vendor/some/model", // two slashes → dropped
      "noslash", // no slash → dropped
      "provider/ ", // trailing space → has whitespace → dropped
      "google/gemini-2.5-pro",
    ].join("\n");
    expect(parseOpencodeModels(stdout)).toEqual([
      "anthropic/claude-sonnet-4",
      "google/gemini-2.5-pro",
      "openai/gpt-5",
    ]);
  });

  test("empty / whitespace-only stdout → empty array", () => {
    expect(parseOpencodeModels("")).toEqual([]);
    expect(parseOpencodeModels("\n  \n\t\n")).toEqual([]);
  });

  test("trims surrounding whitespace on otherwise-valid lines", () => {
    expect(parseOpencodeModels("  anthropic/claude-opus-4  \n")).toEqual([
      "anthropic/claude-opus-4",
    ]);
  });
});

// ---------------------------------------------------------------------------
// agentModels — curated model+effort sets for claude/codex/gemini; opencode's
// models go through a live spawn, so we assert its efforts (static) but not its
// model list. Effort is wired for every provider except gemini.
// ---------------------------------------------------------------------------
describe("agentModels", () => {
  test("claude → the full Claude model ids + the five effort levels", async () => {
    const r = await agentModels("claude");
    expect(r.models).toEqual([
      "claude-opus-5-6",
      "claude-sonnet-5-6",
      "claude-haiku-5-5",
      "claude-fable-5-2",
    ]);
    expect(r.efforts).toEqual(["low", "medium", "high", "xhigh", "max"]);
  });

  test("codex → the curated codex model set + its effort levels", async () => {
    const r = await agentModels("codex");
    expect(r.models).toEqual(["gpt-6.2-sol", "gpt-6.3-astra", "gpt-6.1-terra", "gpt-6-luna"]);
    expect(r.efforts).toEqual(["low", "medium", "high", "xhigh", "max"]);
  });

  test("gemini → the curated gemini model set, no efforts (no CLI lever)", async () => {
    const r = await agentModels("gemini");
    expect(r.models).toEqual(["gemini-helium", "gemini-4-neon", "gemini-4-carbon", "gemini-3.8-flash", "gemini-3.5-flash-lite"]);
    expect(r.efforts).toEqual([]);
  });

  test("opencode → its effort levels (models are a live spawn)", async () => {
    const r = await agentModels("opencode");
    expect(r.efforts).toEqual(["low", "medium", "high"]);
    expect(Array.isArray(r.models)).toBe(true);
  });

  test("unknown id → empty models + efforts", async () => {
    // Cast: agentModels takes AgentId, but the route validates first; this proves
    // the defensive default branch returns empty rather than throwing.
    const r = await agentModels("bogus" as never);
    expect(r).toEqual({ models: [], efforts: [] });
  });
});
