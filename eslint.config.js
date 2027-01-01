import js from '@eslint/js';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import tseslint from 'typescript-eslint';

export default [
  { ignores: ['dist', 'src-tauri'] },
  ...tseslint.configs.recommended,
  {
    files: ['**/*.{ts,tsx,js,jsx}'],
    ...js.configs.recommended,
    languageOptions: {
      ecmaVersion: 2022,
      globals: globals.browser,
      parserOptions: {
        ecmaVersion: 'latest',
        ecmaFeatures: { jsx: true },
        sourceType: 'module',
      },
    },
    plugins: {
      'react-hooks': reactHooks,
    },
    rules: {
      // react-hooks 7 folds the React Compiler diagnostics into the
      // recommended preset as errors. Keep the two classic rules at
      // their preset severity and report the compiler rules as
      // warnings for now: they are worth seeing on every lint run,
      // but adopting them as errors is its own migration (each
      // finding wants a render-logic change, not a drive-by fix).
      ...Object.fromEntries(
        Object.entries(reactHooks.configs.recommended.rules).map(
          ([rule, severity]) => [
            rule,
            rule === 'react-hooks/rules-of-hooks' ||
            rule === 'react-hooks/exhaustive-deps'
              ? severity
              : 'warn',
          ],
        ),
      ),
    },
  },
  {
    // The screenshot harness runs in Node, with what Node provides.
    files: ['scripts/screenshots/**/*.js'],
    languageOptions: {
      globals: { ...globals.browser, ...globals.node },
    },
  },
];
