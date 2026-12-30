import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';

// Resolve the reporter's own YAML instance, including when the project's
// parser is js-yaml 5 (which no longer has an ESM default export). supertap 3
// needs js-yaml 4's default export and still calls safeDump rather than dump.
const avaRequire = createRequire(import.meta.resolve('ava'));
const reporterRequire = createRequire(avaRequire.resolve('supertap'));
const manifestPath = reporterRequire.resolve('js-yaml/package.json');
const manifest = reporterRequire('js-yaml/package.json');
// Patch the ESM instance used by supertap, rather than its separate CJS build.
if (manifest.exports && manifest.exports['.'] && manifest.exports['.'].import) {
  const entry = manifest.exports['.'].import;
  const { default: yaml } = await import(new URL(entry, pathToFileURL(manifestPath)).href);
  if (typeof yaml.safeDump !== 'function') yaml.safeDump = yaml.dump;
} else {
  // js-yaml 3.x has no exports field; the ESM patch does not apply.
}

// Also patch the CJS build — supertap uses require('js-yaml')
try {
  const cjsYaml = reporterRequire('js-yaml');
  if (typeof cjsYaml.safeDump !== 'function') cjsYaml.safeDump = cjsYaml.dump;
} catch { /* ignore: js-yaml 3.x already has safeDump */ }


await import(new URL('cli.js', import.meta.resolve('ava')).href);
