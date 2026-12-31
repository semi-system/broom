// Browser regression test for the actual download controls, with no spec/ files served.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { chromium } = require('playwright-core')
const yaml = require('yaml')

const site = path.resolve(process.argv[2], 'docs/api/v2')
const swagger = path.resolve('mgmt/static/swagger')
const read = file => fs.readFileSync(file, 'utf8')
const expected = JSON.parse(read(path.join(site, 'openapi.json')))

function checkDocument(doc) {
  assert.equal(doc.paths['/api/v2/api-keys'].post.operationId, 'createApiKey')
  assert.equal(doc.paths['/api/v2/api-keys/audit'].get.operationId, 'listApiKeyAudit')
  assert.equal(doc.paths['/api/v2/api-keys/batch-revoke'].post.operationId, 'batchRevokeApiKeys')
  assert.equal(doc.paths['/api/v2/api-keys/{keyId}/rotate'].post.operationId, 'rotateApiKey')
  for (const match of JSON.stringify(doc).matchAll(/"\$ref":"([^"]+)"/g)) {
    assert.ok(match[1].startsWith('#/'), `External reference: ${match[1]}`)
  }
  assert.deepEqual(doc, expected)
}

async function checkKeyOperations(page) {
  await page.getByText('API Keys', { exact: true }).first().click()
  const operations = Object.entries(expected.paths)
    .filter(([url]) => url.startsWith('/api/v2/api-keys'))
    .flatMap(([, item]) => Object.values(item).filter(op => op.operationId))
  assert.equal(operations.length, 8)
  for (const op of operations) {
    await page.getByText(op.summary, { exact: true }).first().waitFor({ state: 'attached' })
  }
}

async function test(page) {
  const origin = 'https://broom.test'
  const reference = read(path.join(site, 'reference/index.html'))
  const ui = read(path.join(swagger, 'index.html')).replace('/api/openapi.json', '/v2/docs/openapi.yaml')
  await page.route(origin + '/**', route => {
    const url = new URL(route.request().url())
    switch (url.pathname) {
      case '/docs/api/v2/reference/':
        return route.fulfill({ contentType: 'text/html', body: reference })
      case '/docs/api/v2/openapi.json':
        return route.fulfill({ path: path.join(site, 'openapi.json') })
      case '/v2/docs':
        return route.fulfill({ contentType: 'text/html', body: ui })
      case '/v2/docs/openapi.yaml':
        return route.fulfill({ path: path.join(site, 'openapi.yaml'), contentType: 'application/yaml' })
      default:
        if (url.pathname.startsWith('/api-docs/')) {
          return route.fulfill({ path: path.join(swagger, path.basename(url.pathname)) })
        }
        return route.abort()
    }
  })

  await page.goto(origin + '/docs/api/v2/reference/')
  await checkKeyOperations(page)
  for (const format of ['JSON', 'YAML']) {
    const [download] = await Promise.all([
      page.waitForEvent('download'),
      page.getByRole('button', { name: 'Download OpenAPI Document as ' + format }).click(),
    ])
    const contents = read(await download.path())
    checkDocument(format === 'JSON' ? JSON.parse(contents) : yaml.parse(contents))
    console.log('Verified Scalar', download.suggestedFilename())
  }

  await page.goto(origin + '/v2/docs')
  const link = page.locator('a[href$="/v2/docs/openapi.yaml"]')
  await link.waitFor()
  await checkKeyOperations(page)
  const response = await page.evaluate(async href => (await fetch(href)).text(), await link.getAttribute('href'))
  checkDocument(yaml.parse(response))
  console.log('Verified Swagger UI download')
}

async function main() {
  const browser = await chromium.launch({ channel: 'chrome' })
  try {
    const page = await browser.newPage()
    page.setDefaultTimeout(10000)
    await test(page)
  } finally {
    await browser.close()
  }
}

main().catch(error => {
  console.error(error.message.slice(0, 800))
  process.exitCode = 1
})
