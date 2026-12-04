# Security policy

Oxidize and Weld are **experimental** and not yet used in production. Security
reports are still very welcome: Oxidize sits on a trust boundary between a
Rust server and PHP, and mistakes there turn into authorization bypasses.

## Supported versions

Only the latest commit on `main` (and, once releases exist, the latest
release) gets fixes. There are no long-term branches yet.

## Reporting a vulnerability

Please **do not open a public issue**. Use GitHub's private vulnerability
reporting: the **Security** tab of this repository, then **Report a
vulnerability**. Include:

- what an attacker can do, and the mode it affects (mode A extension, mode B
  server over php-fpm, mode B with embedded PHP, Weld);
- a minimal reproduction (route definitions, requests, configuration);
- the commit you tested.

You should get an answer within a week. Once a fix is ready, it is released
with a regression test and credited to you in the advisory, unless you prefer
otherwise.

## What is in scope

What mode B guarantees and how to configure it is described in
[docs/oxidize/security.md](docs/oxidize/security.md). The areas where a bug is most likely to be a vulnerability:

- **Mode B trust boundary:** the internal service secret, `/_oxidize/*`
  endpoints, request scopes over FastCGI and in embedded PHP, the
  authorization replay for `#[is_granted]` routes, `access_control` for native
  routes, and the handling of internal `x-oxidize-*` headers.
- **Data crossing PHP <-> Rust:** reading PHP arrays in place
  (`oxidize-php`), the FastCGI and scope framing, the multipart parsers.
- **The shared store** (`oxidize::shared`): segment ownership and permissions,
  corrupted segments.
- **Error output:** internal details (SQL, paths, transport errors) reaching
  clients.

PHP code running inside the application is trusted by design (in mode A, any
PHP code can call into the extension directly); that alone is not a
vulnerability.
