//! Flame Platform — serviços de plataforma do Flame Engine (gate S0/S1).
//!
//! - `cgroup`: gerência de cgroup v2 delegado, subárvores `tab-<id>` com
//!   `memory.max`, `memory.oom.group=1` e `memory.swap.max=0`; sem fallback.
//! - `sandbox`: preparação do processo filho (no_new_privs, namespaces,
//!   seccomp deny-list) antes do `exec`.
//! - `zygote`: protocolo de requisição (socket Unix) e cliente do zygote.
//!
//! Todo `unsafe` desta crate está confinado a chamadas de sistema de baixo
//! nível (fork/exec, prctl, seccomp, unshare, escrita de mapas uid/gid).

pub mod cgroup;
pub mod protocol;
pub mod sandbox;
pub mod zygote;

pub use cgroup::*;
pub use protocol::*;
