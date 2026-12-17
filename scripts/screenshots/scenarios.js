// Every state the interface can show, each as the steps that lead to it.
//
// A scenario names the scene the page opens on (`?preview=<scene>`, see
// src/lib/preview-scenes.ts), the steps that bring it into a state, and
// what must be on the page for the capture to count. Each capture is
// then taken for every variant in variants.js.
//
// A step is one object with one key naming the action; see `step` in
// page.js. A target is a CSS selector or `{ css, text | has, index }`.

import { READY_DEFAULT } from './page.js';

// Shortcuts for the elements the steps keep coming back to.
const row = (index) => ({ css: '.file-row .row-main', index });
const rowCheck = (index) => ({ css: '.file-row .row-check', index });
const nav = (index) => ({ css: '.side-nav .nav-item', index });        // library, without subject, statistics, history, trash, settings
const dock = (index) => ({ css: '.selection-dock .dock-btn', index }); // in the library: duplicates, package, classify, delete, clear
const trashDock = (index) => ({ css: '.selection-dock .dock-btn', index }); // in the trash: restore, delete forever, clear
const tool = (index) => ({ css: '.package-actions .btn', index });     // package, verify, import package, backup
const dropdown = (index) => ({ css: '.dropdown-btn', index });         // sort order, subject
const option = (index) => ({ css: '.dropdown-opt', index });
const chip = (index) => ({ css: '.chip-row .chip', index });
const foot = (index) => ({ css: '.sidebar-foot .mode-toggle', index }); // help, feedback, light/dark
const topbarIcon = (index) => ({ css: '.topbar .icon-btn', index });    // sharing, reload
const ctx = (index) => ({ css: '.ctx-menu .ctx-item', index });         // open, details, select, select copies, copy path, delete
const check = (index) => ({ css: '.bulk-check', index });               // subject, chapter, lesson, kind, school year, tags
const trashCheck = (index) => ({ css: '.trash-row .row-check', index });
const trashRestore = (index) => ({ css: '.trash-row .icon-btn', index });
const modalKind = (index) => ({ css: '.modal-panel .kind-chip', index });
const save = '.modal-panel .modal-foot .btn-primary';
const later = '.modal-panel .modal-foot .btn-ghost';
const search = '.search-box input';
const range = '.font-size-row input';
const block = (index) => `.settings-card .setting-block:nth-of-type(${index})`;
const toEnd = { press: 'End', modifiers: 2 };
const scrollDown = { scroll: 24000 };
const scrolled = [scrollDown, scrollDown, scrollDown];
const addFiles = { click: '.topbar .btn-primary' };
const seed = { click: { css: '.empty-state .btn-hero', index: 1 } };
const RELOCATE_PATH = 'D:\\School\\DarsPack Library';
const FEEDBACK_TEXT = 'جستجو خیلی سریع شده است. فقط دکمه‌ی پشتیبان‌گیری را پیدا نمی‌کردم.';

const detail = {
  chapter: { css: '.detail-form .field-row input', index: 0 },
  note: '.detail-form textarea',
  kind: (index) => ({ css: '.detail-form .kind-chip', index }),
  save: '.detail-save',
  delete: '.detail-delete .btn-danger',
  subject: '.detail-pane .subject-field input',
};

const feedbackForm = [
  { click: foot(1) },
  { click: { css: '.star-btn', index: 3 } },
  { click: '.modal-panel textarea' },
  { type: FEEDBACK_TEXT },
  { click: '.modal-panel .field input' },
  { type: 'sample@example.com' },
];

/**
 * @param {string} group   the gallery's heading
 * @param {object[]} items the scenarios of the group; `id` is short
 *                        and becomes part of the file name.
 */
function group(name, items) {
  return items.map((scenario) => ({ group: name, ...scenario }));
}

export const SCENARIOS = [
  ...group('Shell', [
    { id: 'banner', title: 'The banner of the browser preview', scene: 'library', banner: true, themes: 'all' },
    { id: 'lan-banner', title: 'The sharing banner, while a phone can connect', scene: 'lan-on', expect: ['.lan-banner'], themes: 'all' },
    { id: 'lan-banner-ending', title: 'The sharing banner shortly before sharing turns itself off', scene: 'lan-ending', expect: ['.lan-banner'] },
    { id: 'lan-banner-unlimited', title: 'The sharing banner with the automatic turn-off switched off', scene: 'lan-unlimited', expect: ['.lan-banner'] },
    { id: 'lan-stopped', title: 'Sharing switched off from the banner', scene: 'lan-on', steps: [{ click: '.lan-banner .btn-danger' }], expect: ['.toast'] },
    { id: 'reload', title: 'The library being read again', scene: 'slow', steps: [{ click: topbarIcon(1) }], expect: ['.skeleton-row'], settle: 80 },
    { id: 'library-system-light', title: 'The mode left to a light system', variant: { mode: 'system', colorScheme: 'light' }, captures: 'one' },
    { id: 'library-system-dark', title: 'The mode left to a dark system', variant: { mode: 'system', colorScheme: 'dark' }, captures: 'one' },
  ]),

  ...group('Library', [
    { id: 'library', title: 'The library with its sample files', scene: 'library', sizes: true, themes: 'all' },
    { id: 'library-large', title: 'A long library, more than one page of files', scene: 'library-large' },
    { id: 'library-paging', title: 'The end of the first page, with the way to show more', scene: 'library-large', steps: scrolled, expect: ['.list-foot .btn'] },
    { id: 'library-show-more', title: 'After showing the next page of files', scene: 'library-large', steps: [...scrolled, { click: '.list-foot .btn' }, ...scrolled, { wait: '.list-foot .btn', gone: true }], expect: ['.list-foot'] },
    { id: 'library-issues', title: 'Files flagged as copies, as different versions, or as missing', scene: 'library-issues', themes: 'all' },
    { id: 'library-long-text', title: 'Very long names, notes and tags, and a very long library path', scene: 'library-long-text', themes: 'all' },
    { id: 'library-empty', title: 'An empty library', scene: 'library-empty', sizes: true, themes: 'all' },
    { id: 'library-single', title: 'A library with a single file', scene: 'library-single' },
    { id: 'library-beta', title: 'A pre-release version in the sidebar', scene: 'library-beta', themes: 'all' },
    { id: 'library-unclassified', title: 'The files without a subject', steps: [{ click: nav(1) }], sizes: true },
    { id: 'library-unclassified-many', title: 'Many files without a subject', scene: 'library-large', steps: [{ click: nav(1) }] },
    { id: 'library-unclassified-none', title: 'No file without a subject', scene: 'library-single', steps: [{ click: nav(1) }], expect: ['.no-results'] },
    { id: 'library-unclassified-card', title: 'The statistics card as the way to the files without a subject', steps: [{ click: '.stat-card.clickable' }], expect: ['.file-row'] },
    { id: 'library-unclassified-card-hovered', title: 'The statistics card as the way to the files without a subject, under the pointer', steps: [{ hover: '.stat-card.clickable' }] },
    { id: 'library-font-smallest', title: 'The library with the smallest text', variant: { fontSize: 13 }, captures: 'one' },
    { id: 'library-font-largest', title: 'The library with the largest text', variant: { fontSize: 19 }, captures: 'one' },
  ]),

  ...group('Details', [
    { id: 'detail', title: 'A file open in the detail pane', steps: [{ click: row(0) }], sizes: true, themes: 'all' },
    { id: 'detail-unclassified', title: 'A file without a subject', steps: [{ click: row(7) }], expect: ['.detail-pane'] },
    { id: 'detail-issues', title: 'A file that is a copy, another version, and missing at once', scene: 'library-issues', steps: [{ click: row(17) }], themes: 'all' },
    { id: 'detail-copies', title: 'A file with exact copies in the library, two of them under another name', scene: 'library-issues', steps: [{ click: row(9) }] },
    { id: 'detail-versions', title: 'A file with another file of the same name', scene: 'library-issues', steps: [{ click: row(12) }] },
    { id: 'detail-missing', title: 'A file that is gone from the library folder', scene: 'library-issues', steps: [{ click: row(14) }] },
    { id: 'detail-long-text', title: 'A file with a very long name, note and tags', scene: 'library-long-text', steps: [{ click: row(0) }] },
    { id: 'detail-latin-name', title: 'A file with a long Latin name', scene: 'library-long-text', steps: [{ click: row(1) }] },
    { id: 'detail-nothing-set', title: 'A file with nothing set but its name', scene: 'library-long-text', steps: [{ click: row(3) }] },
    { id: 'detail-edited', title: 'The form changed, not yet saved', steps: [{ click: row(0) }, { set: detail.chapter, value: '۹' }, { click: detail.note }, toEnd, { type: ' تمرین‌های صفحه‌ی ۴۰ حل شود.' }, { click: detail.kind(1) }] },
    { id: 'detail-saving', title: 'The details being saved', scene: 'slow', steps: [{ click: row(0) }, { set: detail.chapter, value: '۹' }, { click: detail.save }], expect: ['.detail-save:disabled'], settle: 80 },
    { id: 'detail-saved', title: 'The details saved', steps: [{ click: row(0) }, { set: detail.chapter, value: '۹' }, { click: detail.save }], expect: ['.detail-save.saved'] },
    { id: 'detail-save-refused', title: 'Details that could not be saved', scene: 'flaky', steps: [{ click: row(0) }, { set: detail.chapter, value: '۹' }, { click: detail.save }], expect: ['.detail-save:not(:disabled)'] },
    { id: 'detail-subject-suggested', title: 'Subjects offered for a file without one', steps: [{ click: row(7) }, { click: detail.subject }], expect: ['.suggest-panel'] },
    { id: 'detail-subject-typed', title: 'A subject typed, the matching ones offered', steps: [{ click: row(7) }, { click: detail.subject }, { type: 'ریا' }], expect: ['.suggest-panel'] },
    { id: 'detail-scrolled', title: 'The lower part of the details: path and digest', steps: [{ click: row(0) }, { scroll: 900, over: '.detail-scroll' }], expect: ['.detail-facts'] },
    { id: 'detail-delete-asked', title: 'Deleting a file: the question whether you are sure', steps: [{ click: row(0) }, { click: detail.delete }], expect: ['.detail-delete .armed'], settle: 80 },
    { id: 'detail-deleted', title: 'A file moved to the trash', steps: [{ click: row(0) }, { click: detail.delete }, { click: detail.delete }], expect: ['.toast'] },
    { id: 'detail-delete-refused', title: 'A file that could not be moved to the trash', scene: 'flaky', steps: [{ click: row(0) }, { click: detail.delete }, { click: detail.delete }], expect: ['.toast.error', '.detail-pane'] },
  ]),

  ...group('Search and filters', [
    { id: 'search', title: 'Searching the library', steps: [{ click: search }, { type: 'ریاضی' }], expect: ['.file-row'] },
    { id: 'search-focused', title: 'The search box focused', steps: [{ click: search }], focused: search },
    { id: 'search-shortcut', title: 'The search box reached by its shortcut', steps: [{ press: 'f', modifiers: 2 }], focused: search },
    { id: 'search-nothing', title: 'A search that finds nothing', steps: [{ click: search }, { type: 'هیچ‌جا' }], expect: ['.no-results'] },
    { id: 'search-in-note', title: 'A search that finds a note', steps: [{ click: search }, { type: 'گرامر' }], expect: ['.file-row'] },
    { id: 'search-in-tag', title: 'A search that finds a tag', steps: [{ click: search }, { type: 'امتحان' }], expect: ['.file-row'] },
    { id: 'filter-kind', title: 'Only one kind of file', steps: [{ click: chip(1) }], expect: ['.file-row'] },
    { id: 'filter-kind-empty', title: 'A kind this library has no file of', scene: 'library-single', steps: [{ click: chip(2) }], expect: ['.no-results'] },
    { id: 'sort-orders', title: 'The orders the list can be sorted in', steps: [{ click: dropdown(0) }], expect: ['.dropdown-pop'] },
    { id: 'sort-name', title: 'Sorted by name', steps: [{ click: dropdown(0) }, { click: option(1) }], expect: ['.file-row'] },
    { id: 'sort-size', title: 'Sorted by size', steps: [{ click: dropdown(0) }, { click: option(2) }], expect: ['.file-row'] },
    { id: 'sort-subject', title: 'Sorted by subject', scene: 'library-large', steps: [{ click: dropdown(0) }, { click: option(3) }], expect: ['.file-row'] },
    { id: 'subjects', title: 'The subjects to narrow the list to', scene: 'library-large', steps: [{ click: dropdown(1) }], expect: ['.dropdown-pop'] },
    { id: 'subject-chosen', title: 'Only one subject', steps: [{ click: dropdown(1) }, { click: option(3) }], expect: ['.file-row'] },
    { id: 'subject-none', title: 'Only the files without a subject', steps: [{ click: dropdown(1) }, { click: option(1) }], expect: ['.file-row'] },
    { id: 'filtered-to-nothing', title: 'A search that finds nothing within one kind', steps: [{ click: chip(1) }, { click: search }, { type: 'zzz' }], expect: ['.no-results'] },
  ]),

  ...group('Selection and menu', [
    { id: 'selection', title: 'Files selected', steps: [{ click: rowCheck(0) }, { click: rowCheck(1) }, { click: rowCheck(4) }], sizes: true, themes: 'all' },
    { id: 'selection-one', title: 'A single file selected', steps: [{ click: rowCheck(2) }], expect: ['.selection-dock'] },
    { id: 'selection-copies', title: 'Every copy in the library selected at once', scene: 'library-issues', steps: [{ click: rowCheck(0) }, { click: dock(0) }], expect: ['.selection-dock'] },
    { id: 'selection-cleared', title: 'The selection cleared', steps: [{ click: rowCheck(0) }, { click: rowCheck(1) }, { click: dock(4) }, { wait: '.selection-dock', gone: true }] },
    { id: 'menu', title: 'The menu of a file', steps: [{ rightClick: row(2) }], sizes: true, themes: 'all' },
    { id: 'menu-item-hovered', title: 'The menu of a file, an entry under the pointer', steps: [{ rightClick: row(2) }, { hover: ctx(0) }] },
    { id: 'menu-danger-hovered', title: 'The menu of a file, the deleting entry under the pointer', steps: [{ rightClick: row(2) }, { hover: '.ctx-menu .ctx-item.danger' }] },
    { id: 'menu-closed', title: 'The menu of a file, closed by a click next to it', steps: [{ rightClick: row(2) }, { click: '.ctx-overlay' }, { wait: '.ctx-menu', gone: true }] },
    { id: 'menu-details', title: 'The details opened from the menu', steps: [{ rightClick: row(2) }, { click: ctx(1) }], expect: ['.detail-pane'] },
    { id: 'menu-select', title: 'A file selected from the menu', steps: [{ rightClick: row(2) }, { click: ctx(2) }], expect: ['.selection-dock'] },
    { id: 'menu-copies', title: 'A file selected together with its copies', scene: 'library-issues', steps: [{ rightClick: row(9) }, { click: ctx(3) }], expect: ['.selection-dock'] },
    { id: 'menu-path-copied', title: 'The library path of a file copied', steps: [{ rightClick: row(2) }, { click: ctx(4) }], expect: ['.toast'] },
    { id: 'menu-delete', title: 'A file moved to the trash from the menu', steps: [{ rightClick: row(2) }, { click: ctx(5) }, { click: ctx(5) }], expect: ['.toast'] },
    { id: 'row-hovered', title: 'A file row under the pointer', steps: [{ hover: row(1) }] },
    { id: 'navigation-hovered', title: 'A navigation item under the pointer', steps: [{ hover: nav(2) }] },
    { id: 'main-button-hovered', title: 'The main button under the pointer', steps: [{ hover: '.topbar .btn-primary' }] },
    { id: 'drag-over', title: 'Files being dragged over the library', steps: [{ dragOver: '.library-head' }], expect: ['.drop-overlay'] },
    { id: 'drag-left', title: 'Files dragged over the library and away again', steps: [{ dragOver: '.library-head' }, { dragLeave: true }, { wait: '.drop-overlay', gone: true }] },
    { id: 'dropped', title: 'Files dropped on the browser preview, which cannot read them', steps: [{ drop: '.library-head' }], expect: ['.modal-panel', '.flag-box-conflict'] },
  ]),

  ...group('Import', [
    { id: 'import-review', title: 'New files waiting to be classified, with a duplicate and an unreadable file', scene: 'import', steps: [addFiles], sizes: true, themes: 'all' },
    { id: 'import-review-many', title: 'More new files than fit into the dialog', scene: 'import-many', steps: [addFiles], expect: ['.review-row'] },
    { id: 'import-review-scrolled', title: 'The review dialog scrolled to its last files', scene: 'import-many', steps: [addFiles, { scroll: 2600, over: '.modal-body' }], expect: ['.modal-body'] },
    { id: 'import-review-suggested', title: 'Subjects offered for a new file', scene: 'import', steps: [addFiles, { click: { css: '.review-row .subject-field input', index: 2 } }], expect: ['.suggest-panel'] },
    { id: 'import-review-edited', title: 'A new file given another kind', scene: 'import', steps: [addFiles, { click: { css: '.review-row .kind-chip', index: 0 } }], expect: ['.review-row'] },
    { id: 'import-review-saving', title: 'The review being saved', scene: 'import', steps: [addFiles, { click: save }], expect: ['.modal-foot .btn-primary:disabled'], settle: 80 },
    { id: 'import-review-saved', title: 'New files classified and saved', scene: 'import', steps: [addFiles, { click: save }, { wait: '.modal-panel', gone: true, timeoutMs: 15000 }], expect: ['.toast', '.file-row'] },
    { id: 'import-review-later', title: 'The review put off: the new files stay without a subject', scene: 'import', steps: [addFiles, { click: later }, { wait: '.modal-panel', gone: true }], expect: ['.file-row'] },
    { id: 'import-refused', title: 'Files that could not be imported', scene: 'flaky', steps: [addFiles], expect: ['.toast.error'] },
    { id: 'package-imported', title: 'A package imported: its files, the duplicate in it, the file it could not read', scene: 'package-import', steps: [{ click: tool(2) }], expect: ['.review-row', '.flag-box-dup'] },
    { id: 'package-import-refused', title: 'A package that could not be imported', scene: 'flaky', steps: [{ click: tool(2) }], expect: ['.toast.error'] },
  ]),

  ...group('Packages and backup', [
    { id: 'package', title: 'Making a package of the whole library', steps: [{ click: tool(0) }], sizes: true, themes: 'all' },
    { id: 'package-exam', title: 'Making an exam package', steps: [{ click: tool(0) }, { click: { css: '.modal-panel .segmented-item', index: 1 } }], expect: ['.review-row'] },
    { id: 'package-exam-narrowed', title: 'An exam package narrowed to some files', steps: [{ click: tool(0) }, { click: { css: '.modal-panel .segmented-item', index: 1 } }, { click: { css: '.modal-panel .chip', index: 1 } }, { click: { css: '.review-row .bulk-check', index: 0 } }], expect: ['.review-row'] },
    { id: 'package-exam-hidden', title: 'An exam package whose filters leave nothing to show, while its files are still counted', steps: [{ click: tool(0) }, { click: { css: '.modal-panel .segmented-item', index: 1 } }, { click: { css: '.modal-panel .chip', index: 0 } }, { click: { css: '.modal-panel .chip', index: 1 } }, { click: { css: '.modal-panel .chip', index: 2 } }, { wait: '.review-row', gone: true }] },
    { id: 'package-selection', title: 'Making a package of the selected files', steps: [{ click: rowCheck(0) }, { click: rowCheck(1) }, { click: dock(1) }], expect: ['.selection-dock', '.toast'] },
    { id: 'package-written', title: 'A package written', steps: [{ click: tool(0) }, { click: save }, { wait: '.modal-panel', gone: true }], expect: ['.toast'] },
    { id: 'package-refused', title: 'A package that could not be written', scene: 'flaky', steps: [{ click: tool(0) }, { click: save }], expect: ['.toast.error'] },
    { id: 'verify-intact', title: 'A package that is intact', scene: 'verify-ok', steps: [{ click: tool(1) }], sizes: true, expect: ['.flag-box'], themes: 'all' },
    { id: 'verify-problems', title: 'A package with problems', scene: 'verify-problems', steps: [{ click: tool(1) }], expect: ['.verify-list'], themes: 'all' },
    { id: 'verify-refused', title: 'A package that could not be checked', scene: 'flaky', steps: [{ click: tool(1) }], expect: ['.toast.error'] },
    { id: 'backup-written', title: 'A backup written', steps: [{ click: tool(3) }], expect: ['.toast'] },
    { id: 'backup-refused', title: 'A backup that could not be written', scene: 'flaky', steps: [{ click: tool(3) }], expect: ['.toast.error'] },
    { id: 'bulk-edit', title: 'Classifying several files at once', steps: [{ click: rowCheck(0) }, { click: rowCheck(3) }, { click: dock(2) }], sizes: true, themes: 'all' },
    { id: 'bulk-edit-filled', title: 'A subject and a kind chosen for several files', steps: [{ click: rowCheck(0) }, { click: rowCheck(3) }, { click: dock(2) }, { click: check(0) }, { click: check(3) }, { click: modalKind(2) }, { click: '.modal-panel .subject-field input' }, { type: 'فیزیک' }, { click: '.modal-panel .modal-body' }], expect: ['.modal-panel'] },
    { id: 'bulk-edit-applied', title: 'Several files classified at once', steps: [{ click: rowCheck(0) }, { click: rowCheck(3) }, { click: dock(2) }, { click: check(0) }, { click: check(3) }, { click: modalKind(2) }, { click: '.modal-panel .subject-field input' }, { type: 'فیزیک' }, { click: save }, { wait: '.modal-panel', gone: true }], expect: ['.toast'] },
  ]),

  ...group('Sharing', [
    { id: 'share-off', title: 'Sharing, switched off', steps: [{ click: topbarIcon(0) }], expect: ['.share-body .btn-hero'] },
    { id: 'share-asking', title: 'Sharing, asking whether it is on', scene: 'slow', steps: [{ click: topbarIcon(0) }], expect: ['.share-body'], settle: 80 },
    { id: 'share-starting', title: 'Sharing being switched on', scene: 'slow', steps: [{ click: topbarIcon(0) }, { wait: '.share-body .btn-hero', timeoutMs: 6000 }, { click: '.share-body .btn-hero' }], expect: ['.share-body .btn-hero:disabled'], settle: 80 },
    { id: 'share-started', title: 'Sharing switched on', scene: 'lan-ready', steps: [{ click: topbarIcon(0) }, { click: '.share-body .btn-hero' }], expect: ['.share-pin'], sizes: true, themes: 'all' },
    { id: 'share-two-addresses', title: 'Sharing on a computer with two network addresses', scene: 'lan-on', steps: [{ click: topbarIcon(0) }], expect: ['.share-url-row'] },
    { id: 'share-ending', title: 'Sharing shortly before it turns itself off', scene: 'lan-ending', steps: [{ click: topbarIcon(0) }], expect: ['.share-remaining'] },
    { id: 'share-unlimited', title: 'Sharing with the automatic turn-off switched off', scene: 'lan-unlimited', steps: [{ click: topbarIcon(0) }], expect: ['.share-pin', '.share-auto-stop'] },
    { id: 'share-unlimited-choice', title: 'Sharing about to start with the automatic turn-off switched off', scene: 'lan-ready', steps: [{ click: topbarIcon(0) }, { click: '.share-auto-stop' }], expect: ['.share-body .btn-hero'] },
    { id: 'share-address-copied', title: 'A sharing address copied', scene: 'lan-on', steps: [{ click: topbarIcon(0) }, { click: '.share-url-row .icon-btn' }], expect: ['.share-url-row'] },
    { id: 'share-refused', title: 'Sharing that could not be switched on', scene: 'flaky', steps: [{ click: topbarIcon(0) }, { click: '.share-body .btn-hero' }], expect: ['.share-body p.modal-sub'] },
    { id: 'share-stopped', title: 'Sharing switched off from its dialog', scene: 'lan-on', steps: [{ click: topbarIcon(0) }, { click: '.modal-foot .btn-danger' }], expect: ['.share-body .btn-hero'] },
  ]),

  ...group('Trash', [
    { id: 'trash', title: 'The trash', scene: 'trash', steps: [{ click: nav(4) }], sizes: true, themes: 'all' },
    { id: 'trash-empty', title: 'An empty trash', steps: [{ click: nav(4) }], expect: ['.empty-box'] },
    { id: 'trash-selection', title: 'Trash entries selected', scene: 'trash', steps: [{ click: nav(4) }, { click: trashCheck(1) }, { click: trashCheck(3) }], expect: ['.selection-dock'] },
    { id: 'trash-empty-asked', title: 'Emptying the trash: the question whether you are sure', scene: 'trash', steps: [{ click: nav(4) }, { click: '.trash-head-actions .btn-danger' }], expect: ['.trash-head-actions .armed'], settle: 80 },
    { id: 'trash-delete-asked', title: 'Deleting forever: the question whether you are sure', scene: 'trash', steps: [{ click: nav(4) }, { click: trashCheck(0) }, { click: trashDock(1) }], expect: ['.selection-dock .armed'], settle: 80 },
    { id: 'trash-restored', title: 'An entry put back into the library', scene: 'trash', steps: [{ click: nav(4) }, { click: trashRestore(0) }], expect: ['.toast'] },
    { id: 'trash-restored-many', title: 'Several entries put back at once', scene: 'trash', steps: [{ click: nav(4) }, { click: trashCheck(0) }, { click: trashCheck(2) }, { click: trashCheck(4) }, { click: trashDock(0) }], expect: ['.toast'] },
    { id: 'trash-busy', title: 'The trash while an entry is being put back', scene: 'slow', steps: [{ click: nav(4) }, { click: trashRestore(0) }], expect: ['.trash-head-actions .btn-danger:disabled'], settle: 80 },
    { id: 'trash-deleted', title: 'An entry deleted forever', scene: 'trash', steps: [{ click: nav(4) }, { click: trashCheck(1) }, { click: trashDock(1) }, { click: trashDock(1) }], expect: ['.toast'] },
    { id: 'trash-emptied', title: 'The trash emptied', scene: 'trash', steps: [{ click: nav(4) }, { click: '.trash-head-actions .btn-danger' }, { click: '.trash-head-actions .btn-danger' }], expect: ['.toast', '.empty-box'] },
    { id: 'trash-restore-refused', title: 'An entry that could not be put back', scene: 'flaky', steps: [{ click: nav(4) }, { click: trashRestore(0) }], expect: ['.toast.error'] },
    { id: 'trash-delete-refused', title: 'An entry that could not be deleted forever', scene: 'flaky', steps: [{ click: nav(4) }, { click: trashCheck(0) }, { click: trashDock(1) }, { click: trashDock(1) }], expect: ['.toast.error'] },
    { id: 'trash-empty-refused', title: 'A trash that could not be emptied', scene: 'flaky', steps: [{ click: nav(4) }, { click: '.trash-head-actions .btn-danger' }, { click: '.trash-head-actions .btn-danger' }], expect: ['.toast.error'] },
    { id: 'toasts', title: 'Several messages at once', scene: 'trash', steps: [{ click: nav(4) }, { click: trashRestore(0) }, { wait: '.trash-row .icon-btn:not(:disabled)' }, { click: trashRestore(1) }, { wait: '.trash-row .icon-btn:not(:disabled)' }, { click: trashRestore(2) }], expect: ['.toast'] },
  ]),

  ...group('Settings', [
    { id: 'settings', title: 'Settings', steps: [{ click: nav(5) }], sizes: true, themes: 'all' },
    { id: 'settings-scrolled', title: 'Settings: the lower part', steps: [{ click: nav(5) }, { scroll: 1600 }], expect: ['.relocate-block'] },
    { id: 'settings-long-path', title: 'Settings with a very long library path', scene: 'library-long-text', steps: [{ click: nav(5) }, { scroll: 1600 }], expect: ['.about-list'] },
    { id: 'settings-rtl-path', title: 'Settings with a library path that reads right to left', scene: 'library-issues', steps: [{ click: nav(5) }, { scroll: 1600 }], expect: ['.about-list'] },
    { id: 'settings-mode-system-light', title: 'Settings after the mode is left to a light system', steps: [{ click: nav(5) }, { click: { css: `${block(2)} .segmented-item`, index: 2 } }], variant: { colorScheme: 'light' }, captures: 'one' },
    { id: 'settings-mode-system-dark', title: 'Settings after the mode is left to a dark system', steps: [{ click: nav(5) }, { click: { css: `${block(2)} .segmented-item`, index: 2 } }], variant: { colorScheme: 'dark' }, captures: 'one' },
    { id: 'settings-text-smallest', title: 'Settings with the smallest text', steps: [{ click: nav(5) }, { click: range }, { press: 'Home' }], expect: [range] },
    { id: 'settings-text-largest', title: 'Settings with the largest text', steps: [{ click: nav(5) }, { click: range }, { press: 'End' }], expect: [range] },
    { id: 'settings-detect-on', title: 'Settings with detection from file content switched on', scene: 'detect-on', steps: [{ click: nav(5) }] },
    { id: 'settings-detect-refused', title: 'Detection from file content that could not be switched on', scene: 'flaky', steps: [{ click: nav(5) }, { click: { css: `${block(5)} .segmented-item`, index: 0 } }], expect: ['.toast.error'] },
    { id: 'settings-move-typed', title: 'Settings: another folder typed in for the library', steps: [{ click: nav(5) }, { click: '#relocate-dest' }, { type: RELOCATE_PATH }], expect: ['.relocate-block'] },
    { id: 'settings-moved', title: 'The library moved to another folder', scene: 'relocate-ok', steps: [{ click: nav(5) }, { click: '#relocate-dest' }, { type: RELOCATE_PATH }, { click: '.relocate-block .btn' }], expect: ['.toast'] },
    { id: 'settings-move-refused', title: 'A library that could not be moved', scene: 'flaky', steps: [{ click: nav(5) }, { click: '#relocate-dest' }, { type: RELOCATE_PATH }, { click: '.relocate-block .btn' }], expect: ['.toast.error'] },
    { id: 'settings-switched', title: 'Another folder opened as the library', scene: 'relocate-ok', steps: [{ click: nav(5) }, { click: '#relocate-dest' }, { type: RELOCATE_PATH }, { click: { css: '.relocate-block .btn', index: 2 } }], expect: ['.toast'] },
    { id: 'settings-switch-refused', title: 'A folder that could not be opened as the library', scene: 'flaky', steps: [{ click: nav(5) }, { click: '#relocate-dest' }, { type: RELOCATE_PATH }, { click: { css: '.relocate-block .btn', index: 2 } }], expect: ['.toast.error'] },
    { id: 'settings-restore-refused', title: 'A backup that could not be restored', steps: [{ click: nav(5) }, { click: { css: '.about-link', index: 1 } }], expect: ['.toast.error'] },
    { id: 'settings-restored', title: 'A backup restored', scene: 'restore-ok', steps: [{ click: nav(5) }, { click: { css: '.about-link', index: 1 } }], expect: ['.toast', '.file-row'] },
  ]),

  ...group('Statistics and history', [
    { id: 'statistics', title: 'Library statistics', scene: 'activity', steps: [{ click: nav(2) }], sizes: true, themes: 'all' },
    { id: 'statistics-unsorted', title: 'Statistics of a library with nothing to count by', steps: [{ click: nav(2) }], expect: ['.stats-grid'] },
    { id: 'statistics-zero', title: 'Statistics of an empty library', scene: 'library-empty', steps: [{ click: nav(2) }], expect: ['.stats-grid'] },
    { id: 'statistics-reading', title: 'Statistics being gathered', scene: 'slow', ready: '.skeleton-row', steps: [{ click: nav(2) }], expect: ['.skeleton-row'], settle: 80 },
    { id: 'history', title: 'Activity history', scene: 'activity', steps: [{ click: nav(3) }], sizes: true, themes: 'all' },
    { id: 'history-empty', title: 'Activity history, still empty', steps: [{ click: nav(3) }], expect: ['.empty-box'] },
    { id: 'history-reading', title: 'Activity history being read', scene: 'slow', ready: '.skeleton-row', steps: [{ click: nav(3) }], expect: ['.skeleton-row'], settle: 80 },
  ]),

  ...group('Help and feedback', [
    { id: 'help', title: 'Help', steps: [{ click: foot(0) }], sizes: true, themes: 'all' },
    { id: 'help-by-key', title: 'Help, opened by its key', steps: [{ press: 'F1' }], expect: ['.help-section'] },
    { id: 'feedback-empty', title: 'Feedback, nothing written yet', steps: [{ click: foot(1) }], expect: ['.star-btn'] },
    { id: 'feedback-topic', title: 'Feedback: the topic list open', steps: [{ click: foot(1) }, { click: '.modal-panel .dropdown-btn' }], expect: ['.dropdown-pop'] },
    { id: 'feedback-rated', title: 'Feedback: four stars given', steps: [{ click: foot(1) }, { click: { css: '.star-btn', index: 3 } }], expect: ['.star-btn.on'] },
    { id: 'feedback-written', title: 'Feedback ready to send', steps: feedbackForm, sizes: true, themes: 'all', expect: ['.modal-panel .modal-foot .btn-primary:not(:disabled)'] },
    { id: 'feedback-sending', title: 'Feedback being sent', scene: 'slow', steps: [...feedbackForm, { click: save }], expect: ['.modal-foot .btn-primary:disabled'], settle: 80 },
    { id: 'feedback-sent', title: 'Feedback sent and saved', steps: [...feedbackForm, { click: save }, { wait: '.modal-panel', gone: true }], expect: ['.toast'] },
    { id: 'feedback-queued', title: 'Feedback saved for later, as sending it failed', scene: 'feedback-queued', steps: [...feedbackForm, { click: save }, { wait: '.modal-panel', gone: true }], expect: ['.toast'] },
    { id: 'feedback-offline', title: 'Feedback saved, sending not set up', scene: 'feedback-offline', steps: [...feedbackForm, { click: save }, { wait: '.modal-panel', gone: true }], expect: ['.toast'] },
  ]),

  ...group('Loading and failure', [
    { id: 'reading', title: 'The library being read', scene: 'slow', ready: '.skeleton-row', sizes: true, settle: 120, themes: 'all' },
    { id: 'reading-trash', title: 'The trash being read', scene: 'slow', steps: [{ click: nav(4) }], expect: ['.skeleton-row'], settle: 80 },
    { id: 'library-unopenable', title: 'A library that could not be opened', scene: 'broken', ready: '.error-card', sizes: true, themes: 'all' },
    { id: 'library-retrying', title: 'Trying again to open the library', scene: 'broken', ready: '.error-card', steps: [{ click: '.error-card .btn-primary' }], expect: ['.skeleton-row'], settle: 80 },
    { id: 'settings-after-load-failure', title: 'Settings reachable after the library could not be opened', scene: 'broken', ready: '.error-card', steps: [{ click: nav(5) }], expect: ['.settings-screen', '.about-list'] },
    { id: 'sample-building', title: 'The sample library being created', scene: 'seed-slow', steps: [seed], expect: ['.empty-state .btn-hero:disabled'], settle: 80 },
    { id: 'sample-built', title: 'The sample library created', scene: 'library-empty', steps: [seed], expect: ['.toast', '.file-row'] },
    { id: 'sample-refused', title: 'A sample library that could not be created', scene: 'seed-refused', steps: [seed], expect: ['.toast.error'] },
  ]),
];

/** The selectors a capture waits for before its first step. */
export { READY_DEFAULT };
