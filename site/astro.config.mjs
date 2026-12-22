import mdx from '@astrojs/mdx';
import sitemap from '@astrojs/sitemap';
import { defineConfig } from 'astro/config';

export default defineConfig({
  site: 'https://lemmadb.com',
  trailingSlash: 'never',
  build: { format: 'file' },
  // Removes only white space that nobody would see.
  compressHTML: true,
  // A color means something here, so code has none.
  markdown: { syntaxHighlight: false },
  integrations: [mdx(), sitemap()],
});
