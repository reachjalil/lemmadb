// Answers only what isn't a file of the site. While a new version is on its way to all of Cloudflare's machines, some
// of them don't have its files yet. A browser would remember that for a year, as public/_headers says for /files.
export default {
  async fetch(request, { ASSETS }) {
    const { body, status, headers } = await ASSETS.fetch(request);
    const answer = new Response(body, { status, headers });
    answer.headers.set('Cache-Control', 'no-store');
    return answer;
  },
};
