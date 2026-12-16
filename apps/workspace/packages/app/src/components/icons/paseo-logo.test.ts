import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { build } from "esbuild";
import { describe, expect, it } from "vitest";

const CANONICAL_SVG = readFileSync(
  path.resolve(import.meta.dirname, "../../../../../assets/brand/pilsner/pilsner-mark-brown.svg"),
  "utf8",
);
const CANONICAL_PATH = CANONICAL_SVG.match(/d="([^"]+)"/)?.[1] ?? "";
const CANONICAL_LOCKUP_SVG = readFileSync(
  path.resolve(import.meta.dirname, "../../../../../assets/brand/pilsner/pilsner-logo-horizontal-duo.svg"),
  "utf8",
);
const CANONICAL_LOCKUP_PATHS = [...CANONICAL_LOCKUP_SVG.matchAll(/<path[^>]* d="([^"]+)"/g)].map(
  (match) => match[1],
);
const CANONICAL_LOCKUP_MARK_PATH = CANONICAL_LOCKUP_PATHS[0] ?? "";
const CANONICAL_LOCKUP_WORDMARK_PATH = CANONICAL_LOCKUP_PATHS[1] ?? "";

async function renderWebProbe(contents: string) {
  const { outputFiles } = await build({
    stdin: {
      contents,
      resolveDir: path.resolve(import.meta.dirname, "../../.."),
      loader: "jsx",
    },
    bundle: true,
    platform: "node",
    format: "cjs",
    write: false,
    mainFields: ["browser", "module", "main"],
    conditions: ["browser"],
    resolveExtensions: [".web.tsx", ".web.ts", ".web.js", ".tsx", ".ts", ".js", ".json"],
    alias: { "react-native": "react-native-web", "@": path.resolve(import.meta.dirname, "../..") },
    jsx: "automatic",
    define: { __DEV__: "true", "process.env.NODE_ENV": '"development"' },
  });
  return spawnSync(process.execPath, ["-"], {
    input: outputFiles[0].text,
    encoding: "utf8",
  });
}

describe("PaseoLogo", () => {
  it("renders the approved glass with theme colors and an explicit color override", async () => {
    const result = await renderWebProbe(`
      import React from "react";
      import { renderToStaticMarkup } from "react-dom/server";
      import { StyleSheet, UnistylesRuntime } from "react-native-unistyles";
      import { PaseoLogo } from "./src/components/icons/paseo-logo";

      StyleSheet.configure({
        themes: {
          light: { colorScheme: "light" },
          dark: { colorScheme: "dark" },
        },
        settings: { initialTheme: "light" },
      });

      const explicit = renderToStaticMarkup(<PaseoLogo size={24} color="#123456" />);
      const light = renderToStaticMarkup(<PaseoLogo size={32} />);
      UnistylesRuntime.setTheme("dark");
      const dark = renderToStaticMarkup(<PaseoLogo size={32} />);
      console.log(JSON.stringify({ explicit, light, dark }));
    `);

    expect(result.status, result.stderr).toBe(0);
    const rendered = JSON.parse(result.stdout) as {
      explicit: string;
      light: string;
      dark: string;
    };

    expect(CANONICAL_PATH.length).toBeGreaterThan(0);
    expect(rendered.explicit).toContain('width="24"');
    expect(rendered.explicit).toContain('height="24"');
    expect(rendered.explicit).toContain('viewBox="7.8 2.5 24.6 34.5"');
    expect(rendered.explicit).toContain(`d="${CANONICAL_PATH}"`);
    expect(rendered.explicit).toContain('fill="#123456"');
    expect(rendered.explicit).toContain('aria-label="Pilsner"');
    expect(rendered.light).toContain('width="32"');
    expect(rendered.light).toContain('fill="#5C3310"');
    expect(rendered.dark).toContain('fill="#F4B41A"');
  });

  it("renders the approved Pilsner lockup as two outlined paths", async () => {
    const result = await renderWebProbe(`
      import React from "react";
      import { renderToStaticMarkup } from "react-dom/server";
      import { StyleSheet, UnistylesRuntime } from "react-native-unistyles";
      import { PaseoLockup } from "./src/components/icons/paseo-logo";

      StyleSheet.configure({
        themes: {
          light: { colorScheme: "light" },
          dark: { colorScheme: "dark" },
        },
        settings: { initialTheme: "light" },
      });

      const explicit = renderToStaticMarkup(<PaseoLockup height={22} color="#123456" />);
      const light = renderToStaticMarkup(<PaseoLockup height={22} />);
      UnistylesRuntime.setTheme("dark");
      const dark = renderToStaticMarkup(<PaseoLockup height={22} />);
      console.log(JSON.stringify({ explicit, light, dark }));
    `);

    expect(result.status, result.stderr).toBe(0);
    const rendered = JSON.parse(result.stdout) as {
      explicit: string;
      light: string;
      dark: string;
    };

    expect(CANONICAL_LOCKUP_MARK_PATH.length).toBeGreaterThan(0);
    expect(CANONICAL_LOCKUP_WORDMARK_PATH.length).toBeGreaterThan(0);
    expect(rendered.explicit).toContain('height="22"');
    expect(rendered.explicit).toContain('viewBox="-2 -140.64 573.7 160.82"');
    expect(rendered.explicit).toContain(`d="${CANONICAL_LOCKUP_MARK_PATH}"`);
    expect(rendered.explicit).toContain(`d="${CANONICAL_LOCKUP_WORDMARK_PATH}"`);
    expect(rendered.explicit.match(/fill="#123456"/g)).toHaveLength(2);
    expect(rendered.explicit).not.toContain("<text");

    expect(rendered.light).toContain('fill="#F4B41A"');
    expect(rendered.light).toContain('fill="#5C3310"');
    expect(rendered.dark).toContain('fill="#F4B41A"');
    expect(rendered.dark).toContain('fill="#FFFFFF"');
  });
});
