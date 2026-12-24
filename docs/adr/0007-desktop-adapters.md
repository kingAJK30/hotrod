# The core works on any Wayland desktop, and window features need an adapter

Wayland has no standard way to list or arrange windows across all desktops. Hotrod's main jobs therefore cannot depend on window information. Seeing and placing windows goes through optional adapters, with sway first, and without one apps still open but are not arranged.
