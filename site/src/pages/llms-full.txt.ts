import { docs, markdown } from '../lib/docs';

export const GET = () => new Response(docs.map(markdown).join('\n---\n\n'));
