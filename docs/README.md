# Broom site

Source of https://broom.hainth.edu.vn, built with Jekyll by the Pages workflow. Not published.

- When you change the visible content of a page, set its `last_modified_at:` to today. It feeds `<lastmod>` in
  `sitemap.xml` and `dateModified` in the page's JSON-LD.
- `date:` is the day the page was first added; leave it.
- The FAQ on `internet-cafe-diskless.md` lives in its front matter (`faq:`); the page and its `FAQPage` JSON-LD are both
  rendered from it. Links there must point to `.html`.
- All pages share the Open Graph image `images/og-broom.jpg` (1200×630).

## Pages deployment

Select GitHub Actions under Settings → Pages → Build and deployment → Source.
The Pages workflow stages the OpenAPI entry, its `spec/` directory and an offline ZIP in the temporary checkout
before Jekyll runs and verifies the published copy before upload. Keep the source contract in `api/v2/`.

To preview Scalar from the repository root, run the following commands and
open http://127.0.0.1:4000/docs/api/v2/reference/ in a browser.

```sh
site=$(mktemp -d)
cp -R docs "$site/source"
cp -R api/v2/openapi.yaml api/v2/spec "$site/source/docs/api/v2/"
(cd "$site/source/docs/api/v2" && zip -q -r openapi.zip openapi.yaml spec)
jekyll serve --source "$site/source" --destination "$site/public" --host 127.0.0.1 --port 4000
```

In another terminal, run `bash api/v2/check-site.sh http://127.0.0.1:4000`
from the repository root. Use the actual preview port. The check compares
each served YAML file and each ZIP entry with the working tree and checks
the Scalar URL and download links. Repeat the staging steps after source
changes to refresh the preview copy and ZIP.
