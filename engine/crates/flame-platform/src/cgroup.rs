//! cgroup v2 delegado: hierarquia de controle e conteúdo, uma subárvore
//! `tab-<id>` por aba.
//!
//! O documento (seção 9.2/9.10) exige cgroup v2 sem fallback: sem delegação o
//! navegador não inicia conteúdo e mostra diagnóstico. Esta crate implementa o
//! contrato mecânico; o navegador entra num scope delegado (systemd user scope
//! com `Delegate=yes`) ou recebe um helper mínimo.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const CONTROL_NAME: &str = "flame-control.slice";
pub const CONTENT_NAME: &str = "flame-content.slice";
pub const TAB_PREFIX: &str = "tab-";
pub const PROC_CONTROL: &str = "flame-control.procs";
pub const PROC_CONTENT: &str = "flame-content.procs";

#[derive(Debug)]
pub enum CgroupError {
    Io { path: PathBuf, source: io::Error },
    NoCgroupV2,
    NotDelegated(String),
    InvalidValue(String),
    TabNotFound(u32),
}

impl fmt::Display for CgroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CgroupError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            CgroupError::NoCgroupV2 => write!(f, "cgroup v2 não disponível ou sem controlador memory"),
            CgroupError::NotDelegated(m) => write!(f, "cgroup não delegado ao navegador: {m}"),
            CgroupError::InvalidValue(m) => write!(f, "valor inválido: {m}"),
            CgroupError::TabNotFound(id) => write!(f, "aba {id} sem subárvore cgroup"),
        }
    }
}

impl std::error::Error for CgroupError {}

impl CgroupError {
    fn io(path: &Path, source: io::Error) -> Self {
        CgroupError::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, CgroupError>;

/// Configuração do orçamento dos slices, em bytes.
#[derive(Debug, Clone, Copy)]
pub struct SliceConfig {
    pub control_max: u64,
    pub control_min: u64,
    pub content_max: u64,
    pub content_high: u64,
    pub content_pids_max: u32,
    pub guard_bytes: u64,
    pub max_tabs: u32,
    pub tab_quota: u64,
}

impl Default for SliceConfig {
    /// Orçamento-alvo do Flame 2G (seção 10.2): controle 192 MiB, conteúdo
    /// 1 GiB, 3 abas vivas, guarda e swap zero no conteúdo. Metas a validar em
    /// S0/S1, não medições.
    fn default() -> Self {
        const MIB: u64 = 1024 * 1024;
        Self {
            control_max: 192 * MIB,
            control_min: 96 * MIB,
            content_max: 1024 * MIB,
            content_high: 896 * MIB,
            content_pids_max: 256,
            guard_bytes: 64 * MIB,
            max_tabs: 3,
            tab_quota: (1024 * MIB - 3 * 0) / 3, // recalculado por prepare()
        }
    }
}

/// Estatísticas da subárvore de uma aba (valores do kernel, em bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabStats {
    pub tab_id: u32,
    pub memory_current: u64,
    pub memory_peak: u64,
    pub oom: u64,
    pub oom_kill: u64,
    pub oom_group_kill: u64,
    pub max_events: u64,
    pub pids_current: u32,
}

/// Gerencia a hierarquia delegada:
/// `<root>/flame-control.slice` e `<root>/flame-content.slice/tab-<id>`.
pub struct CgroupManager {
    root: PathBuf,
    control: PathBuf,
    content: PathBuf,
    config: SliceConfig,
    /// Quota efetiva de cada aba; soma das quotas ≤ content_max - guarda.
    tab_quota: u64,
}

fn read_trimmed(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| CgroupError::io(path, e))
}

fn write_str(path: &Path, value: &str) -> Result<()> {
    fs::write(path, value).map_err(|e| CgroupError::io(path, e))
}

/// Descobre o diretório do cgroup v2 atual do processo a partir de
/// `/proc/self/cgroup` (`0::/caminho`).
pub fn current_cgroup_dir() -> Result<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup")
        .map_err(|e| CgroupError::io(Path::new("/proc/self/cgroup"), e))?;
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .ok_or(CgroupError::NoCgroupV2)?;
    let root = Path::new("/sys/fs/cgroup");
    let controllers = root.join("cgroup.controllers");
    let ctrl = fs::read_to_string(&controllers).map_err(|e| CgroupError::io(&controllers, e))?;
    if !ctrl.split_whitespace().any(|c| c == "memory") {
        return Err(CgroupError::NoCgroupV2);
    }
    let clean = line.trim_start_matches('/');
    Ok(if clean.is_empty() {
        root.to_path_buf()
    } else {
        root.join(clean)
    })
}

/// Cria a hierarquia a partir de um cgroup raiz delegado.
///
/// Requisitos: o chamador tem escrita no `root` e o `root` foi delegado
/// (`Delegate=yes`). Move todos os processos atuais do `root` para o slice de
/// controle, habilita `memory` e `pids` em `subtree_control`, e configura os
/// dois slices e a folha de conteúdo.
pub fn prepare_in(root: &Path, config: SliceConfig) -> Result<CgroupManager> {
    if config.content_max == 0 || config.control_max == 0 || config.max_tabs == 0 {
        return Err(CgroupError::InvalidValue(
            "content_max, control_max e max_tabs precisam ser > 0".into(),
        ));
    }
    if config.guard_bytes >= config.content_max {
        return Err(CgroupError::InvalidValue(
            "guard_bytes deve ser menor que content_max".into(),
        ));
    }
    // 1. Confere que o root expõe os controladores necessários.
    let controllers_path = root.join("cgroup.controllers");
    let controllers = read_trimmed(&controllers_path)?;
    for need in ["memory", "pids"] {
        if !controllers.split_whitespace().any(|c| c == need) {
            return Err(CgroupError::NotDelegated(format!(
                "controlador `{need}` ausente em {}",
                root.display()
            )));
        }
    }

    // 2. Cria slices.
    let control = root.join(CONTROL_NAME);
    let content = root.join(CONTENT_NAME);
    for dir in [&control, &content] {
        if let Err(e) = fs::create_dir(dir) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(CgroupError::io(dir, e));
            }
        }
    }

    // 3. Move todos os processos do root para o slice de controle. Sem isso o
    // kernel recusa habilitar controladores de domínio em subtree_control.
    let root_procs_path = root.join("cgroup.procs");
    let procs = fs::read_to_string(&root_procs_path)
        .map_err(|e| CgroupError::io(&root_procs_path, e))?;
    let self_pid = std::process::id();
    let control_procs = control.join("cgroup.procs");
    for pid in procs.split_whitespace() {
        if pid.is_empty() {
            continue;
        }
        // Escrever o próprio pid funciona; processos já saíram podem dar ESRCH.
        let mut moved = false;
        let mut last_err = None;
        for _ in 0..4 {
            match fs::write(&control_procs, pid) {
                Ok(()) => {
                    moved = true;
                    break;
                }
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {
                    moved = true;
                    break;
                }
                Err(e) => {
                    // O kernel pode reportar EBUSY durante migração em lote.
                    if e.raw_os_error() == Some(libc::EBUSY) {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        last_err = Some(e);
                        continue;
                    }
                    last_err = Some(e);
                    break;
                }
            }
        }
        if !moved {
            if pid.parse::<u32>().ok() == Some(self_pid) {
                return Err(CgroupError::NotDelegated(format!(
                    "não foi possível mover o próprio processo para {}: {}",
                    CONTROL_NAME,
                    last_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "erro desconhecido".into())
                )));
            }
        }
    }

    // 4. Habilita controladores nos filhos.
    let subtree = root.join("cgroup.subtree_control");
    let current = read_trimmed(&subtree).unwrap_or_default();
    let mut wanted = String::new();
    for c in ["memory", "pids"] {
        if !current.split_whitespace().any(|x| x == c) {
            wanted.push('+');
            wanted.push_str(c);
            wanted.push(' ');
        }
    }
    if !wanted.is_empty() {
        write_str(&subtree, wanted.trim_end()).map_err(|e| match e {
            CgroupError::Io { source, .. } if source.raw_os_error() == Some(libc::EBUSY) => {
                CgroupError::NotDelegated(
                    "cgroup raiz ainda tem processos ao habilitar subtree_control".into(),
                )
            }
            other => other,
        })?;
    }

    // 5. Configura slice de controle (prioridade, não reserva de memória).
    configure_common(&control, config.control_max, None, 128)?;
    set_optional(&control.join("memory.min"), config.control_min)?;
    set_optional(&control.join("memory.low"), config.control_min)?;

    // 6. Slice de conteúdo: sem swap, high para pressão, guarda.
    let guard = config.guard_bytes;
    if config.content_max <= guard {
        return Err(CgroupError::InvalidValue(
            "content_max precisa exceder guard_bytes".into(),
        ));
    }
    configure_common(
        &content,
        config.content_max,
        Some(config.content_high),
        config.content_pids_max as u64,
    )?;
    write_str(&content.join("memory.swap.max"), "0")?;
    // Habilita os controladores no slice de conteúdo para as folhas `tab-*`.
    write_str(&content.join("cgroup.subtree_control"), "+memory +pids")?;
    // O slice pai de conteúdo não usa oom.group=1 (um OOM no pai não deve
    // matar todas as abas por design); a folha da aba usa.

    let usable = config.content_max - guard;
    let tab_quota = usable / config.max_tabs as u64;
    if tab_quota == 0 {
        return Err(CgroupError::InvalidValue(
            "quota por aba calculada é zero".into(),
        ));
    }

    Ok(CgroupManager {
        root: root.to_path_buf(),
        control,
        content,
        config,
        tab_quota,
    })
}

fn configure_common(
    dir: &Path,
    max: u64,
    high: Option<u64>,
    pids_max: u64,
) -> Result<()> {
    write_str(&dir.join("memory.max"), &max.to_string())?;
    if let Some(high) = high {
        write_str(&dir.join("memory.high"), &high.to_string())?;
    }
    write_str(&dir.join("pids.max"), &pids_max.to_string())?;
    Ok(())
}

fn set_optional(path: &Path, value: u64) -> Result<()> {
    if path.exists() {
        write_str(path, &value.to_string())?;
    }
    Ok(())
}

impl CgroupManager {
    /// Detecta o cgroup atual e prepara a hierarquia nele.
    pub fn prepare_current(config: SliceConfig) -> Result<Self> {
        let root = current_cgroup_dir()?;
        prepare_in(&root, config)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn control_dir(&self) -> &Path {
        &self.control
    }

    pub fn content_dir(&self) -> &Path {
        &self.content
    }

    pub fn config(&self) -> SliceConfig {
        self.config
    }

    /// Quota hard de cada aba (bytes), derivada de `(content_max - guarda) /
    /// max_tabs`. A soma das quotas cabe no slice de conteúdo com guarda.
    pub fn tab_quota(&self) -> u64 {
        self.tab_quota
    }

    pub fn tab_dir(&self, tab_id: u32) -> PathBuf {
        self.content.join(format!("{TAB_PREFIX}{tab_id}"))
    }

    /// Cria a subárvore `tab-<id>` com `memory.max`, `memory.high`,
    /// `memory.swap.max=0`, `memory.oom.group=1` e `pids.max`.
    pub fn create_tab(&self, tab_id: u32) -> Result<PathBuf> {
        let dir = self.tab_dir(tab_id);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(CgroupError::io(&dir, e)),
        }
        // `memory.high` igual ao max: a pressão preventiva é feita por PSI +
        // amostragem do controlador (evicção antes do hard cap), não pelo
        // throttle anônimo do kernel, que pode empacar a aba indefinidamente
        // em workloads sem página recuperável. O hard cap continua sendo o
        // `memory.max` com `oom.group=1`.
        configure_common_in(&dir, self.tab_quota, Some(self.tab_quota), 32)?;
        write_str(&dir.join("memory.swap.max"), "0")?;
        write_str(&dir.join("memory.oom.group"), "1")?;
        Ok(dir)
    }

    /// Cria e configura uma aba com teto explícito (limitado à quota do
    /// pool) — usado quando o controlador reduz a cota de abas frias.
    pub fn create_tab_with_quota(&self, tab_id: u32, quota: u64) -> Result<PathBuf> {
        if quota == 0 || quota > self.tab_quota {
            return Err(CgroupError::InvalidValue(format!(
                "quota {quota} fora do intervalo 1..={}",
                self.tab_quota
            )));
        }
        let dir = self.tab_dir(tab_id);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(CgroupError::io(&dir, e)),
        }
        configure_common_in(&dir, quota, Some(quota), 32)?;
        write_str(&dir.join("memory.swap.max"), "0")?;
        write_str(&dir.join("memory.oom.group"), "1")?;
        Ok(dir)
    }

    /// Ajusta a quota de uma aba existente.
    pub fn set_tab_quota(&self, tab_id: u32, quota: u64) -> Result<()> {
        if quota == 0 || quota > self.tab_quota {
            return Err(CgroupError::InvalidValue(format!(
                "quota {quota} fora do intervalo 1..={}",
                self.tab_quota
            )));
        }
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Err(CgroupError::TabNotFound(tab_id));
        }
        write_str(&dir.join("memory.max"), &quota.to_string())?;
        write_str(&dir.join("memory.high"), &quota.to_string())?;
        Ok(())
    }

    /// Coloca um processo (tipicamente o filho recém-forkado pelo zygote) na
    /// subárvore da aba.
    pub fn attach(&self, tab_id: u32, pid: u32) -> Result<()> {
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Err(CgroupError::TabNotFound(tab_id));
        }
        write_str(&dir.join("cgroup.procs"), &pid.to_string())
    }

    /// Move um processo de volta para o slice de controle (ex.: após falha de
    /// criação antes do exec).
    pub fn attach_control(&self, pid: u32) -> Result<()> {
        write_str(&self.control.join("cgroup.procs"), &pid.to_string())
    }

    pub fn tab_pids(&self, tab_id: u32) -> Result<Vec<u32>> {
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Err(CgroupError::TabNotFound(tab_id));
        }
        let text = read_trimmed(&dir.join("cgroup.procs"))?;
        Ok(text
            .split_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
            .collect())
    }

    pub fn stats(&self, tab_id: u32) -> Result<TabStats> {
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Err(CgroupError::TabNotFound(tab_id));
        }
        let current = read_trimmed(&dir.join("memory.current"))?
            .parse::<u64>()
            .map_err(|e| CgroupError::InvalidValue(format!("memory.current: {e}")))?;
        let peak = fs::read_to_string(dir.join("memory.peak"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let events = fs::read_to_string(dir.join("memory.events")).unwrap_or_default();
        let mut oom = 0;
        let mut oom_kill = 0;
        let mut oom_group_kill = 0;
        let mut max_events = 0;
        for line in events.lines() {
            let mut it = line.split_whitespace();
            let Some(k) = it.next() else { continue };
            let Some(v) = it.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            match k {
                "oom" => oom = v,
                "oom_kill" => oom_kill = v,
                "oom_group_kill" => oom_group_kill = v,
                "max" => max_events = v,
                _ => {}
            }
        }
        let pids_current = fs::read_to_string(dir.join("pids.current"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        Ok(TabStats {
            tab_id,
            memory_current: current,
            memory_peak: peak,
            oom,
            oom_kill,
            oom_group_kill,
            max_events,
            pids_current,
        })
    }

    /// Mata a subárvore inteira da aba atomicamente (`cgroup.kill`) e espera
    /// esvaziar. O kernel conclui os OOMs em andamento; o controlador nunca
    /// mata um processo individualmente.
    pub fn kill_tab(&self, tab_id: u32) -> Result<()> {
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Err(CgroupError::TabNotFound(tab_id));
        }
        let kill = dir.join("cgroup.kill");
        if kill.exists() {
            write_str(&kill, "1")?;
        } else {
            // Fallback da API do kernel: SIGKILL em todos os pids listados.
            for pid in self.tab_pids(tab_id).unwrap_or_default() {
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
        // Espera drenar (o kernel pode levar alguns ms).
        for _ in 0..200 {
            let pids = self.tab_pids(tab_id).unwrap_or_default();
            if pids.is_empty() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err(CgroupError::InvalidValue(format!(
            "aba {tab_id} não esvaziou após cgroup.kill"
        )))
    }

    /// Mata e remove a subárvore da aba.
    pub fn destroy_tab(&self, tab_id: u32) -> Result<()> {
        let dir = self.tab_dir(tab_id);
        if !dir.exists() {
            return Ok(());
        }
        self.kill_tab(tab_id)?;
        // memory.oom.group / eventos podem manter referência por um instante.
        for _ in 0..50 {
            match fs::remove_dir(&dir) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => return Err(CgroupError::io(&dir, e)),
            }
        }
        Err(CgroupError::InvalidValue(format!(
            "não foi possível remover {}",
            dir.display()
        )))
    }

    /// Soma de `memory.current` de todas as folhas `tab-*` (para a contagem
    /// pública de consumo por subárvore).
    pub fn total_tab_memory(&self) -> Result<u64> {
        let mut total = 0u64;
        for entry in fs::read_dir(&self.content).map_err(|e| CgroupError::io(&self.content, e))? {
            let entry = entry.map_err(|e| CgroupError::io(&self.content, e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(rest) = name.strip_prefix(TAB_PREFIX) {
                if let Ok(id) = rest.parse::<u32>() {
                    if let Ok(stats) = self.stats(id) {
                        total = total.saturating_add(stats.memory_current);
                    }
                }
            }
        }
        Ok(total)
    }
}

/// Configuração de uma subárvore de aba. `memory.max` primeiro, depois
/// `memory.high` (o kernel rejeita `high` acima de `max`).
fn configure_common_in(
    dir: &Path,
    max: u64,
    high: Option<u64>,
    pids_max: u64,
) -> Result<()> {
    write_str(&dir.join("memory.max"), &max.to_string())?;
    if let Some(high) = high {
        write_str(&dir.join("memory.high"), &high.to_string())?;
    }
    write_str(&dir.join("pids.max"), &pids_max.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_budget_math_fits_content_with_guard() {
        let c = SliceConfig::default();
        let quota = (c.content_max - c.guard_bytes) / c.max_tabs as u64;
        assert!(quota * c.max_tabs as u64 <= c.content_max - c.guard_bytes);
        assert_eq!(quota, 320 * 1024 * 1024);
    }

    #[test]
    fn reads_current_cgroup_dir() {
        match current_cgroup_dir() {
            Ok(dir) => {
                assert!(dir.starts_with("/sys/fs/cgroup"));
                assert!(dir.join("cgroup.procs").exists());
            }
            Err(CgroupError::NoCgroupV2) => { /* ambiente sem cgroup v2 */ }
            Err(e) => panic!("erro inesperado: {e}"),
        }
    }

    #[test]
    fn rejects_invalid_config() {
        let tmp = std::env::temp_dir().join(format!("flame-cg-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let mut cfg = SliceConfig::default();
        cfg.content_max = 0;
        assert!(matches!(
            super::prepare_in(&tmp, cfg),
            Err(CgroupError::InvalidValue(_)) | Err(CgroupError::Io { .. })
        ));
        let _ = fs::remove_dir_all(&tmp);
    }
}
