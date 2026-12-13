// Posts one comment on a pull request that points at the screenshots of
// the latest run, or updates the comment an earlier run left. It uses the
// GitHub CLI the runner has; nothing else is needed.
//
// Environment: GH_TOKEN, GITHUB_REPOSITORY, PR_NUMBER, RUN_URL, GIT_SHA,
// and SUMMARY, the summary.md of the run.

import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { promisify } from 'node:util';

const run = promisify(execFile);

// The first line of the comment, by which the next run finds it.
const MARK = '<!-- darspack-screenshots -->';
const ARTIFACT = 'screenshots';

async function gh(args) {
  const { stdout } = await run('gh', args, { maxBuffer: 32 * 1024 * 1024 });
  return stdout;
}

/** `gh api` with a JSON body read from a file, so nothing passes through a shell. */
async function ghJson(endpoint, body) {
  const folder = await mkdtemp(path.join(tmpdir(), 'darspack-comment-'));
  const file = path.join(folder, 'body.json');
  await writeFile(file, JSON.stringify(body));
  try {
    return await gh(['api', endpoint, '--input', file]);
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
}

async function main() {
  const env = process.env;
  for (const name of ['GH_TOKEN', 'GITHUB_REPOSITORY', 'PR_NUMBER', 'RUN_URL', 'GIT_SHA', 'SUMMARY']) {
    if (!env[name]) throw new Error(`${name} is not set.`);
  }
  const repo = env.GITHUB_REPOSITORY;
  const number = env.PR_NUMBER;
  const report = (await readFile(env.SUMMARY, 'utf8')).trim();

  const body = [
    MARK,
    '',
    `The latest run's screenshots of the interface, for commit \`${env.GIT_SHA.slice(0, 10)}\`: **[open the run](${env.RUN_URL})**, download the \`${ARTIFACT}\` artifact and open \`index.html\` in a browser.`,
    '',
    report.replace(/^## Screenshots of the interface\s*\n/, ''),
  ].join('\n');

  // With --slurp every page of the answer is one array of its own.
  const pages = JSON.parse(await gh(['api', `repos/${repo}/issues/${number}/comments`, '--paginate', '--slurp']));
  const own = pages.flat().find((comment) => comment.body.startsWith(MARK));
  if (own) {
    await ghJson(`repos/${repo}/issues/comments/${own.id}`, { body });
    process.stdout.write(`Updated screenshot comment ${own.id} on pull request ${number}.\n`);
    return;
  }
  await ghJson(`repos/${repo}/issues/${number}/comments`, { body });
  process.stdout.write(`Posted the screenshot comment on pull request ${number}.\n`);
}

main().catch((error) => {
  process.stderr.write(`${error.stack ?? error}\n`);
  process.exitCode = 1;
});
