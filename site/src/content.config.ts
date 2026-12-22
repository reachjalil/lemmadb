import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { z } from 'astro/zod';

/** The parts of the documentation, in their order. */
export const parts = ['Start', 'Use it', 'Understand it', 'Change it'] as const;

const docs = defineCollection({
  loader: glob({ pattern: '*.md', base: 'src/content/docs' }),
  schema: z.object({
    title: z.string(),
    description: z.string().max(170),
    part: z.enum(parts),
    order: z.number(),
    /** Whether a reader needs the repository to follow the page */
    source: z.boolean().default(false),
  }),
});

export const collections = { docs };
