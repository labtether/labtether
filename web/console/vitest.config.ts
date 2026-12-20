import { configDefaults, defineConfig } from "vitest/config";

const jsdomOnlyTsFiles = [
  "app/components/terminal/__tests__/consoleShortcuts.test.ts",
  "app/components/terminal/__tests__/replaySilencer.test.ts",
  "app/hooks/__tests__/useNotificationChannels.test.ts",
];

export default defineConfig({
  test: {
    projects: [
      {
        test: {
          name: "node",
          environment: "node",
          include: [
            "app/**/__tests__/**/*.test.ts",
            "lib/__tests__/**/*.test.ts",
            "scripts/__tests__/**/*.test.mjs",
          ],
          exclude: [...configDefaults.exclude, ...jsdomOnlyTsFiles],
        },
      },
      {
        test: {
          name: "jsdom",
          environment: "jsdom",
          include: [
            "app/**/__tests__/**/*.test.tsx",
            "lib/__tests__/**/*.test.tsx",
            ...jsdomOnlyTsFiles,
          ],
        },
      },
    ],
  },
});
