import { describe, expect, it } from "vitest";

import INDEX from "../index.html?raw";
import { SEMANTIC_BANDS, SEMANTIC_PALETTES, semanticLine, setSemanticColorTheme } from "./semanticColors";
import { SENDER_COLORS } from "./senderColors";
import STYLES from "./styles.css?raw";
import { THEME_LABELS, isLightTheme, type ThemeMode } from "./types";

const MODES = Object.keys(THEME_LABELS) as ThemeMode[];

// Record<ThemeMode, …> makes the compiler check the palettes a theme is
// looked up in; the stylesheet and the pre-paint script in index.html are
// plain text, and a theme missing from either shows up only at runtime — as
// the dark palette with no warning.
describe("every theme", () => {
  it("has a palette block in the stylesheet", () => {
    for (const mode of MODES) {
      // The dark palette is the :root default the others override.
      if (mode === "dark") continue;
      expect(STYLES, mode).toContain(`:root[data-theme="${mode}"] {`);
    }
  });

  it("declares the color-scheme its canvas needs", () => {
    for (const mode of MODES) {
      if (mode === "dark") continue;
      const block = STYLES.slice(
        STYLES.indexOf(`:root[data-theme="${mode}"] {`),
      );
      const scheme = isLightTheme(mode) ? "light" : "dark";
      expect(block.slice(0, block.indexOf("}")), mode).toContain(
        `color-scheme: ${scheme};`,
      );
    }
  });

  it("tints every Sender tag color", () => {
    // A token missing from a theme block falls back to the dark :root shade.
    for (const mode of MODES) {
      const head = mode === "dark" ? ":root {" : `:root[data-theme="${mode}"] {`;
      const block = STYLES.slice(STYLES.indexOf(head));
      for (const [name] of SENDER_COLORS) {
        expect(block.slice(0, block.indexOf("\n}")), `${mode} ${name}`).toMatch(
          new RegExp(`--tag-${name}: #[0-9a-f]{6};`),
        );
      }
    }
  });

  it("is accepted by the first-paint guard in index.html", () => {
    for (const mode of MODES) {
      expect(INDEX, mode).toContain(`"${mode}"`);
    }
  });

  it("colors semantic ranges and bands", () => {
    for (const mode of MODES) {
      expect(SEMANTIC_PALETTES[mode].red, mode).toMatch(/^#[0-9a-f]{6}$/);
      expect(SEMANTIC_BANDS[mode].error, mode).toMatch(/^#[0-9a-f]{6}$/);
    }
  });

  it("colors prompted shell command arguments", () => {
    setSemanticColorTheme("dark");
    const rangeColor = (input: string, token: string) => {
      const start = input.indexOf(token);
      return semanticLine(input).ranges.find(
        (range) => range.start === start && range.end === start + token.length,
      )?.color;
    };
    const shell =
      "user@host:~$ echo $HOME --color=always | grep 'two words' 127.0.0.1 aa:bb:cc:dd:ee:ff /etc/hosts -n 0xFF | cat";
    expect(rangeColor(shell, "echo")).toBe(SEMANTIC_PALETTES.dark.cyan);
    expect(rangeColor(shell, "$HOME")).toBe(SEMANTIC_PALETTES.dark.coral);
    expect(rangeColor(shell, "--color")).toBe(SEMANTIC_PALETTES.dark.orange);
    expect(rangeColor(shell, "|")).toBe(SEMANTIC_PALETTES.dark.lime);
    expect(rangeColor(shell, "'two words'")).toBe(SEMANTIC_PALETTES.dark.yellow);
    expect(rangeColor(shell, "127.0.0.1")).toBe(SEMANTIC_PALETTES.dark.mint);
    expect(rangeColor(shell, "aa:bb:cc:dd:ee:ff")).toBe(SEMANTIC_PALETTES.dark.mint);
    expect(rangeColor(shell, "/etc/hosts")).toBe(SEMANTIC_PALETTES.dark.yellow);
    expect(rangeColor(shell, "-n")).toBe(SEMANTIC_PALETTES.dark.orange);
    expect(rangeColor(shell, "0xFF")).toBe(SEMANTIC_PALETTES.dark.purple);
    expect(rangeColor(shell, "cat")).toBe(SEMANTIC_PALETTES.dark.cyan);

    const powershell =
      "PS C:\\Users\\alice> Get-ChildItem /NoProfile -Force -and $env:PATH C:\\Users\\alice\\file.txt .\\files\\foo.txt 42";
    expect(rangeColor(powershell, "Get-ChildItem")).toBe(SEMANTIC_PALETTES.dark.cyan);
    expect(rangeColor(powershell, "/NoProfile")).toBe(SEMANTIC_PALETTES.dark.orange);
    expect(rangeColor(powershell, "-Force")).toBe(SEMANTIC_PALETTES.dark.orange);
    expect(rangeColor(powershell, "-and")).toBe(SEMANTIC_PALETTES.dark.lime);
    expect(rangeColor(powershell, "$env:PATH")).toBe(SEMANTIC_PALETTES.dark.coral);
    expect(rangeColor(powershell, "C:\\Users\\alice\\file.txt")).toBe(
      SEMANTIC_PALETTES.dark.yellow,
    );
    expect(rangeColor(powershell, ".\\files\\foo.txt")).toBe(
      SEMANTIC_PALETTES.dark.yellow,
    );
    expect(rangeColor(powershell, "42")).toBe(SEMANTIC_PALETTES.dark.purple);

    const statusText =
      "false true known important unknown sudo access operation debug 1/2/24 20241129T102030Z 13:00 GMT";
    const status = semanticLine(statusText);
    const statusColor = (token: string) => {
      const start = statusText.indexOf(token);
      return status.ranges.find(
        (range) => range.start === start && range.end === start + token.length,
      )?.color;
    };
    expect(statusColor("false")).toBe(SEMANTIC_PALETTES.dark.red);
    expect(statusColor("true")).toBe(SEMANTIC_PALETTES.dark.green);
    expect(statusColor("known")).toBe(SEMANTIC_PALETTES.dark.green);
    expect(statusColor("important")).toBe(SEMANTIC_PALETTES.dark.red);
    expect(statusColor("unknown")).toBe(SEMANTIC_PALETTES.dark.red);
    expect(statusColor("sudo")).toBe(SEMANTIC_PALETTES.dark.amber);
    expect(statusColor("access")).toBe(SEMANTIC_PALETTES.dark.blue);
    expect(statusColor("operation")).toBe(SEMANTIC_PALETTES.dark.blue);
    expect(statusColor("debug")).toBe(SEMANTIC_PALETTES.dark.violet);
    expect(statusColor("1/2/24")).toBe(SEMANTIC_PALETTES.dark.orchid);
    expect(statusColor("20241129T102030Z")).toBe(SEMANTIC_PALETTES.dark.orchid);
    expect(statusColor("13:00 GMT")).toBe(SEMANTIC_PALETTES.dark.green);
  });

  it("recognizes Linux help and Ubuntu MOTD structures", () => {
    setSemanticColorTheme("dark");
    expect(semanticLine("usage: conda [-h] [-v] [-V] COMMAND ...").ranges.length).toBeGreaterThan(0);
    expect(semanticLine("options:").ranges.some((range) => range.color)).toBe(true);
    expect(semanticLine("Welcome to Ubuntu 22.04.5 LTS").ranges.length).toBeGreaterThan(0);
    expect(semanticLine("Last login: Sun Nov 29 22:28:04").ranges.length).toBeGreaterThan(0);
  });
});
