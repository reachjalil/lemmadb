import mdx from '@astrojs/mdx';
import sitemap from '@astrojs/sitemap';
import { defineConfig } from 'astro/config';

export default defineConfig({
  site: 'https://lemmadb.com',
  trailingSlash: 'never',
  // A page has its styles in it. So it looks right at once, also while a new version is still on its way to
  // all of Cloudflare's machines.
  build: { format: 'file', inlineStylesheets: 'always', assets: 'files' },
  // Removes only white space that nobody would see.
  compressHTML: true,
  // A color means something here, so code has none.
  markdown: { syntaxHighlight: false },
  integrations: [mdx(), sitemap()],
});
