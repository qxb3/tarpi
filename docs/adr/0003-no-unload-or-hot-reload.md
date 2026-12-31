# ADR 0003: No unload or hot reload

Status: accepted

Plugins are loaded once per process and never unloaded; there is no hot reload or live
SDK upgrade. Enable/disable changes gate callbacks and providers immediately where
possible; new plugin loads and code updates require a new process. Removing a loaded
plugin leaves its library mapped until exit. This avoids dangling function pointers,
thread-local destructor hazards, and provider races on Linux/macOS/Windows. Recovery from
faults is quarantine plus restart.
