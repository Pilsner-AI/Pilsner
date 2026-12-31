# Source and artifact boundaries

Original Pilsner implementation is covered by the standard FSL-1.1-ALv2
in LICENSE. The change date is computed for each version from its first public
release; the future license is Apache-2.0. Public integration libraries,
including the Rust SDK in crates/client, use Apache-2.0. See LICENSE-APACHE.

Existing Apache-licensed application, protocol and integration sources retain
their terms, notices and copyright. See NOTICE, apps/workspace/LICENSE and
upstream.md. The graphical client includes test-only fixtures derived from the
pinned client and server; see the README with those fixtures. No code from the
separate AGPL importer is included.

Pilsner is a trademark of MCP Capital LLC. The software licenses do not grant
permission to brand another product as Pilsner or Paseo. Keep the original
attribution and notices when redistributing the software.

Enterprise management, the official managed host and commercial services are
proprietary features unlocked by an Enterprise license in the same Pilsner product.
An official host download includes the proprietary runtime executables and
their notices. The independently buildable public source excludes their source,
the license issuer, and commercial services. Their licenses do not modify
upstream terms or the rights granted by any third-party dependency.

Before distributing a particular build, generate a dependency inventory from
its lockfiles, inspect packaged assets and native artifacts, and include all
applicable attribution and license files. A passing source export does not
substitute for a packaged-artifact review.
