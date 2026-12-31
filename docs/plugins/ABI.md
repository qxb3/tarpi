# ABI 1

## Exported symbol

Every plugin cdylib exports `tarpi_plugin_v1`, returning `*const PluginDescriptor`.
`export!` generates it and wraps every callback so panics become `plugin_fault` errors.

```rust
#[repr(C)]
pub struct PluginDescriptor {
    pub abi_major: u32,
    pub abi_minor: u32,
    pub id: *const c_char,
    pub version: *const c_char,
    pub create: Option<CreateFn>,
    pub dispatch: Option<DispatchFn>,
    pub release: Option<ReleaseFn>,
    pub destroy: Option<DestroyFn>,
}
```

`create` returns an opaque instance pointer. `dispatch` receives the instance, a context
pointer (caller-owned `CallContext`), an opcode, and input JSON bytes, returning a buffer.
`release` frees a buffer returned by the host or plugin; `destroy` frees the instance after
`shutdown`.

## Host API table

During `create`/`dispatch` the host passes a pointer to `HostApi`:

```rust
#[repr(C)]
pub struct HostApi {
    pub context: *mut c_void,
    pub abi_minor: u32,
    pub call: Option<HostCallFn>,
    pub release: Option<HostReleaseFn>,
    pub post_event: Option<HostPostEventFn>,
}
```

`call` executes a host method (see [HOST_API.md](HOST_API.md)) and returns an owned
buffer; `release` frees it. `post_event` queues an asynchronous plugin event and is
thread-safe.

## Buffers and errors

`PluginBuffer { ptr, len }` owns UTF-8 JSON bytes. The producer allocates and the
consumer releases with the matching release function. Zero-length responses may use a
null pointer. Non-zero status carries a JSON `PluginError { code, message }`.

## Opcodes

`init=1`, `hook=2`, `command=3`, `input=4`, `key_action=5`, `surface=6`, `worker=7`,
`event=8`, `tick=9`, `deactivate=10`, `activate=11`, `shutdown=12`, `service=13`,
`cli=14`, `settings_changed=15`.

## Versioning

ABI 1 uses major `1`. Minor versions negotiate to the lower common minor (`min(host,
plugin)`). Additive fields/hooks/registrations must be ignored by older peers (serde
unknown fields are ignored). Breaking wire changes bump the major and the symbol name
(`tarpi_plugin_v2`). SDK releases are tagged `plugin-sdk-vX.Y.Z`; plugins pin a tag.
No unload/hot-reload ABI exists.
