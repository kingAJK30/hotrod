# Rust core, with Python only in separate add-ons

Hotrod is a long-running service that handles sandboxing, D-Bus and Wayland, which suits Rust, while speech and 3D generation depend on Python libraries. The Rust service owns everything in v1, including the agent loop, because that loop mostly makes HTTP calls to a model server. Python add-ons run as separate optional processes.

## Considered Options

- **Rust service with a Python agent loop:** quicker to experiment with, but needs two languages and a protocol between them from day one.
- **Python first, Rust later:** the fastest start, paid for with a rewrite.
