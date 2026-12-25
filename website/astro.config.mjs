import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import { BASE, SITE } from './scripts/site.mjs';

const group = (label, ru, items) => ({ label, translations: { ru }, items });
const folder = (directory) => [{ autogenerate: { directory } }];

export default defineConfig({
  site: SITE,
  base: BASE,
  // Smart punctuation would turn `--flag` in prose and headings into a dash.
  markdown: { processor: satteri({ features: { smartPunctuation: false } }) },
  integrations: [
    starlight({
      title: 'ShamirDB',
      defaultLocale: 'root',
      locales: {
        root: { label: 'English', lang: 'en' },
        ru: { label: 'Русский', lang: 'ru' },
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/shamir-db/shamir-db' }],
      sidebar: [
        'when-to-use',
        group('Start', 'Начало', ['docs/start/quickstart', 'docs/start/rust', 'docs/start/node']),
        group('Learn', 'Учебник', folder('docs/learn')),
        group('How-to', 'Рецепты', folder('docs/how-to')),
        group('Reference', 'Справочник', folder('docs/reference')),
        group('Explanation', 'Устройство', folder('docs/explain')),
        'limitations',
        'security',
      ],
    }),
  ],
});
