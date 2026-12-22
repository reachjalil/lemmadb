/** Prompts to copy into an assistant. Each one stands on llms.txt, which is written to be taught from. */
export const prompts = [
  {
    title: 'Explain it to me',
    whom: 'You don’t write code.',
    text: `Read https://lemmadb.com/llms.txt and teach me what LemmaDB is. I'm not a programmer.
Start with one everyday example, such as moving money between two accounts when the power fails.
Then explain what a proof adds that a test can't, and what has not been proved yet.
Use short steps, and ask me one question after each step to see if I followed.
If you can't open the page, tell me and don't guess.`,
  },
  {
    title: 'Teach me Rattle',
    whom: 'You know a little programming.',
    text: `Teach me the basics of Rattle, Anthropic's language for programs that carry proofs, with LemmaDB as the example.
Read https://lemmadb.com/llms.txt and https://github.com/anthropics/rattle first.
Take the function "visible" from LemmaDB. Explain what it does, then what its "ensures" line promises, then how a proof checker can be sure of that for every input.
Then give me three small exercises, easiest first, and check my answers.
If you can't open a page, tell me and don't guess.`,
  },
  {
    title: 'What could I do with it?',
    whom: 'You have an idea, or want one.',
    text: `Read https://lemmadb.com/llms.txt. Ask me what I do and what I'd like to build or learn.
Then suggest three things I could try with LemmaDB, from an evening to a month.
For each, say what works today and what LemmaDB can't do yet. It's a research preview, so leave out anything that would put important data in it.
If you can't open the page, tell me and don't guess.`,
  },
];
