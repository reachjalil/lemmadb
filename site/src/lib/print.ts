/** What the database said, as HTML. The site's build and the browser both use it. */
import { type Answer, isNumber, pointer, type Problem, type Said, type Status } from './play';

const escaped: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' };
export const text = (raw: string) => raw.replace(/[&<>"]/g, (c) => escaped[c]);

export const prompt = (status: Status) => `bank=${{ idle: '', open: '*', failed: '!' }[status]}&gt;`;

export function asked(sql: string, status: Status): string {
  return `<pre class="asked"><span class="prompt">${prompt(status)}</span> ${text(sql)}</pre>`;
}

export function print(said: Said, sql: string): string {
  return said.answers.map(answer).join('') + (said.error ? problem(said.error, sql, 'ERROR') : '');
}

function answer(it: Answer): string {
  const notices = it.notices.map((notice) => problem(notice, '', notice.severity)).join('');
  if (!it.columns) return `${notices}<p class="tag">${text(it.tag)}</p>`;
  const side = it.columns.map(([, type]) => (isNumber(type) ? ' class="number"' : ''));
  const head = it.columns.map(([name], i) => `<th scope="col"${side[i]}>${text(name)}</th>`).join('');
  const cell = (value: string | null, i: number) =>
    `<td${side[i]}>${value === null ? '<span class="null">NULL</span>' : text(value)}</td>`;
  const rows = it.rows.map((row) => `<tr>${row.map(cell).join('')}</tr>`).join('');
  const count = `(${it.rows.length} row${it.rows.length === 1 ? '' : 's'})`;
  return `${notices}<table><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table><p class="tag">${count}</p>`;
}

function problem(it: Problem, sql: string, severity: string): string {
  const lines = [`${severity}:  ${it.message}`];
  if (it.at !== null && sql) {
    const { line, mark } = pointer(sql, it.at);
    lines.push(line, mark);
  }
  if (it.detail) lines.push(`DETAIL:  ${it.detail}`);
  if (it.hint) lines.push(`HINT:  ${it.hint}`);
  return `<pre class="problem">${text(lines.join('\n'))}</pre>`;
}
