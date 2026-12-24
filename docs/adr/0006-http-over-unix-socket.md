# The API is HTTP over a Unix socket

Clients in any language should be able to use Hotrod, but other users and web pages must not reach a service that can run commands. HTTP with JSON and an event stream on a Unix socket gives simple tooling, with access limited by file permissions.

## Considered Options

- **HTTP on localhost:** easier to reach, but any local process or web page can try to connect, so it needs tokens and origin checks.
- **D-Bus:** native to the desktop, but awkward for streaming text and for non-desktop clients.
