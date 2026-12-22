import { grouped, site } from '../lib/docs';

export const GET = () => {
  const list = grouped.map(({ part, pages }) =>
    `## ${part}\n\n${pages.map((it) => `- [${it.data.title}](${site}/docs/${it.id}.md): ${it.data.description}`).join('\n')}`);
  return new Response(`# Documentation of LemmaDB\n\n${list.join('\n\n')}\n`);
};
