# Security

Please report a hole in private, not in an issue: on GitHub, **Security**, then
[**Report a vulnerability**](https://github.com/reiern70/antilia-status/security/advisories/new). Say which version or
commit you run, and how to see the hole; a guess is welcome too. You are told when it is read, and named in the notes of
the version that closes it, unless you would rather not be.

Until there is a release, corrections are made on the `main` branch alone. After it, they are made for the newest
release.

## What counts

- Something private on the public page, or before whoever is not signed in: an address, a reason of a failure, a secret,
  a monitor that is not public.
- A check, a webhook or a plugin in WebAssembly that reaches a private network which `ANTILIA_ALLOWED_NETWORKS` does not
  open.
- Doing what an administrator does without being one, or making their browser do it.
- A plugin in WebAssembly that leaves its limits, or an answer to a check that stops the program or fills its memory.

## What is known

- A plugin that is a program makes its own connections, and only Linux keeps it from the server's files:
  [docs/plugins.md](docs/plugins.md#what-it-is-kept-from) tells how far. Install only what you would run yourself.
- The proxy limits how many requests an address may make, not this program:
  [docs/installing.md](docs/installing.md#the-requests-of-one-address).
