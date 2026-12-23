import { defineConfig } from 'vitest/config';

/** The live tests in a real browser; `vitest.config.ts` leaves them out. */
export default defineConfig({
  test: {
    include: ['src/platform/__tests__/live-browser/**/*.test.ts'],
    testTimeout: 30_000,
  },
});
