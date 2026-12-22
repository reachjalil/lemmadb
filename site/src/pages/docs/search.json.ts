import { sections } from '../../lib/docs';

export const GET = () => Response.json(sections());
