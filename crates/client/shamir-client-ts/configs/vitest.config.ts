import { configDefaults, defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    // For the browser platform's argon2-browser; see the setup file.
    setupFiles: ['./configs/vitest.setup.ts'],
    testTimeout: 90_000,
    // Run by `vitest.browser.config.ts`: they need a browser.
    exclude: [...configDefaults.exclude, 'src/platform/__tests__/live-browser/**'],
  },
});
