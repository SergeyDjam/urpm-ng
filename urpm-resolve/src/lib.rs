//! Heuristic dependency resolver.
//!
//! The resolver follows the reference architecture: choose candidates first,
//! then close the dependency graph. It handles versioned dependencies, file
//! dependencies, virtual `rpmlib()`/`config()` entries, skip/prefer policies,
//! architectures, conflicts, and upgrades. SAT solving and complex alternative
//! provider search are intentionally out of scope for this stage.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use urpm_api::{
    AutoSelectRequest, Dep, DepOp, Evr, InstalledPkg, PackageMeta, PkgId, ResolveOptions,
    ResolveRequest, Resolver, TxAction, TxPlan, TxStep, UrpmError,
};
use urpm_config::PatternSet;
use urpm_core::compare_evr;

/// Failure while building a transaction plan.
#[derive(Debug, thiserror::Error)]
pub enum ResolutionError {
    #[error("package '{0}' not found")]
    NotFound(String),

    #[error("unresolved dependency '{dep}' required by '{package}' (chain: {chain})")]
    Unsatisfied {
        package: String,
        dep: String,
        chain: String,
    },

    #[error("conflict: '{package}' conflicts with '{other}'")]
    Conflict { package: String, other: String },

    #[error("cannot remove '{package}': required by '{required_by}' ({dependency})")]
    RequiredBy {
        package: String,
        dependency: String,
        required_by: String,
    },

    #[error("invalid skip/prefer pattern: {0}")]
    InvalidPattern(String),
}

impl From<ResolutionError> for UrpmError {
    fn from(value: ResolutionError) -> Self {
        UrpmError::Resolution(value.to_string())
    }
}

/// Default heuristic resolver.
#[derive(Debug, Default, Clone, Copy)]
pub struct HeuristicResolver;

impl Resolver for HeuristicResolver {
    fn resolve(&self, req: &ResolveRequest<'_>) -> urpm_api::Result<TxPlan> {
        resolve(req).map_err(Into::into)
    }

    fn auto_select(&self, req: &AutoSelectRequest<'_>) -> urpm_api::Result<TxPlan> {
        auto_select(req).map_err(Into::into)
    }
}

/// Resolves explicitly requested package names.
pub fn resolve(req: &ResolveRequest<'_>) -> Result<TxPlan, ResolutionError> {
    let mut planner = Planner::new(req.installed, req.candidates, &req.options)?;

    for name in req.names {
        let installed = planner
            .installed_by_name
            .get(name)
            .and_then(|list| list.first())
            .copied()
            .map(|pkg| {
                (
                    pkg.id(),
                    pkg.nevra.evr.clone(),
                    pkg.nevra.arch.clone(),
                    pkg.nevra.name.clone(),
                )
            });

        let installed_arch = installed.as_ref().map(|(_, _, arch, _)| arch.as_str());
        let best = planner.best_root(name, installed_arch);

        match (best, installed) {
            (Some(candidate), Some((from, from_evr, arch, installed_name))) => {
                let cmp = compare_evr(&candidate.nevra.evr, &from_evr);
                if cmp == Ordering::Greater {
                    planner.upgrade_names.insert(installed_name);
                    planner.process_package(
                        candidate,
                        TxAction::Upgrade { from },
                        Some(arch.as_str()),
                        Vec::new(),
                    )?;
                } else if cmp == Ordering::Less && req.options.downgrade {
                    planner.upgrade_names.insert(installed_name);
                    planner.process_package(
                        candidate,
                        TxAction::Downgrade { from },
                        Some(arch.as_str()),
                        Vec::new(),
                    )?;
                } else {
                    planner.already_installed.insert(from);
                }
            }
            (Some(candidate), None) => {
                planner.process_package(candidate, TxAction::Install, None, Vec::new())?;
            }
            (None, Some((id, _, _, _))) => {
                planner.already_installed.insert(id);
            }
            (None, None) => return Err(ResolutionError::NotFound(name.clone())),
        }
    }

    planner.finish()
}

/// Options for removing installed packages.
#[derive(Debug, Clone, Default)]
pub struct RemoveOptions {
    pub allow_nodeps: bool,
    pub force: bool,
    /// Remove reverse-dependents instead of refusing the transaction
    /// (`urpme --auto`).
    pub cascade: bool,
    /// Scriptlet-only requirements per installed package. They are marked
    /// `[*]` by URPM and are ignored by the removal closure.
    pub scriptlet: HashMap<PkgId, HashSet<String>>,
}

/// Plans removal of installed packages, checking reverse dependencies.
pub fn remove(
    installed: &[InstalledPkg],
    names: &[String],
    options: &RemoveOptions,
) -> Result<TxPlan, ResolutionError> {
    let mut selected: BTreeMap<PkgId, &InstalledPkg> = BTreeMap::new();
    for name in names {
        let mut found = false;
        for package in installed {
            if &package.nevra.name == name {
                selected.insert(package.id(), package);
                found = true;
            }
        }
        if !found {
            return Err(ResolutionError::NotFound(name.clone()));
        }
    }

    let debug_cascade = std::env::var_os("URPM_DEBUG_CASCADE").is_some();
    let skip_dependencies = options.allow_nodeps || options.force;
    if !skip_dependencies {
        // `urpme --auto` removes reverse-dependents instead of refusing the
        // transaction. Grow the removal closure until no package depends on
        // something that is only provided by the selected set.
        loop {
            let mut changed = false;
            'scan: for package in installed {
                if selected.contains_key(&package.id()) {
                    continue;
                }
                for dependency in &package.requires {
                    if virtual_dependency(dependency) {
                        continue;
                    }
                    if options
                        .scriptlet
                        .get(&package.id())
                        .is_some_and(|names| names.contains(&dependency.name))
                    {
                        if debug_cascade {
                            eprintln!(
                                "cascade: ignore {} scriptlet dependency {}",
                                package.nevra, dependency
                            );
                        }
                        continue;
                    }
                    let provided_by_selected = selected
                        .values()
                        .any(|candidate| installed_pkg_satisfies(candidate, dependency));
                    if !provided_by_selected {
                        continue;
                    }
                    let still_available = installed.iter().any(|candidate| {
                        !selected.contains_key(&candidate.id())
                            && installed_pkg_satisfies(candidate, dependency)
                    });
                    if still_available {
                        if debug_cascade {
                            eprintln!(
                                "cascade: keep {} because {} is still available",
                                package.nevra, dependency
                            );
                        }
                        continue;
                    }
                    if !options.cascade {
                        return Err(ResolutionError::RequiredBy {
                            package: selected_provider_name(&selected, dependency)
                                .unwrap_or_else(|| dependency.name.clone()),
                            dependency: dependency.to_string(),
                            required_by: package.nevra.to_string(),
                        });
                    }
                    if debug_cascade {
                        eprintln!(
                            "cascade: remove {} because {} is only provided by the selected set",
                            package.nevra, dependency
                        );
                    }
                    selected.insert(package.id(), package);
                    changed = true;
                    break 'scan;
                }
            }
            if !changed {
                break;
            }
        }
    }

    let mut order = Vec::new();
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    for id in selected.keys() {
        visit_removal(id, &selected, &mut order, &mut visited, &mut visiting);
    }
    order.reverse();

    let steps = order
        .into_iter()
        .filter_map(|id| selected.get(&id).map(|package| (id, *package)))
        .map(|(_, package)| TxStep {
            action: TxAction::Erase,
            package: meta_from_installed(package),
            reason: None,
            source: None,
        })
        .collect();

    Ok(TxPlan {
        steps,
        total_download_size: 0,
        total_install_size: 0,
        already_installed: Vec::new(),
    })
}

fn selected_provider_name(
    selected: &BTreeMap<PkgId, &InstalledPkg>,
    dependency: &Dep,
) -> Option<String> {
    selected
        .values()
        .find(|package| installed_pkg_satisfies(package, dependency))
        .map(|package| package.nevra.to_string())
}

fn visit_removal(
    id: &PkgId,
    selected: &BTreeMap<PkgId, &InstalledPkg>,
    order: &mut Vec<PkgId>,
    visited: &mut HashSet<PkgId>,
    visiting: &mut HashSet<PkgId>,
) {
    if visited.contains(id) || visiting.contains(id) {
        return;
    }
    visiting.insert(id.clone());
    if let Some(package) = selected.get(id) {
        for dependency in &package.requires {
            if let Some((provider, _)) = selected
                .iter()
                .find(|(_, candidate)| installed_pkg_satisfies(candidate, dependency))
            {
                visit_removal(provider, selected, order, visited, visiting);
            }
        }
    }
    visiting.remove(id);
    visited.insert(id.clone());
    order.push(id.clone());
}

/// Selects upgrades for installed packages.
pub fn auto_select(req: &AutoSelectRequest<'_>) -> Result<TxPlan, ResolutionError> {
    let mut planner = Planner::new(req.installed, req.candidates, &req.options)?;
    let mut seen = HashSet::new();

    for installed in req.installed {
        let key = (installed.nevra.name.clone(), installed.nevra.arch.clone());
        if !seen.insert(key) {
            continue;
        }

        let Some(candidate) = planner.best_root(&installed.nevra.name, Some(&installed.nevra.arch))
        else {
            continue;
        };
        if candidate.nevra.evr.version == installed.nevra.evr.version
            && candidate.nevra.evr.release == installed.nevra.evr.release
        {
            // Same version-release with a different epoch is usually a
            // distepoch/metadata difference, not an upgrade.
            continue;
        }
        if compare_evr(&candidate.nevra.evr, &installed.nevra.evr) != Ordering::Greater {
            continue;
        }

        planner.upgrade_names.insert(installed.nevra.name.clone());
        planner.process_package(
            candidate,
            TxAction::Upgrade {
                from: installed.id(),
            },
            Some(installed.nevra.arch.as_str()),
            Vec::new(),
        )?;
    }

    planner.remove_broken_dependents();
    planner.finish()
}

#[derive(Clone)]
struct Planner<'a> {
    installed: &'a [InstalledPkg],
    options: &'a ResolveOptions,
    skip: PatternSet,
    prefer: PatternSet,
    by_name: HashMap<String, Vec<&'a PackageMeta>>,
    by_provide: HashMap<String, Vec<&'a PackageMeta>>,
    by_file: HashMap<String, Vec<&'a PackageMeta>>,
    installed_by_name: HashMap<String, Vec<&'a InstalledPkg>>,
    selected: BTreeMap<PkgId, PackageMeta>,
    actions: HashMap<PkgId, TxAction>,
    already_installed: BTreeSet<PkgId>,
    upgrade_names: HashSet<String>,
    obsolete_names: HashSet<String>,
    erased: BTreeMap<PkgId, PackageMeta>,
    erased_reasons: BTreeMap<PkgId, String>,
}

impl<'a> Planner<'a> {
    fn new(
        installed: &'a [InstalledPkg],
        candidates: &'a [PackageMeta],
        options: &'a ResolveOptions,
    ) -> Result<Self, ResolutionError> {
        let skip = PatternSet::parse_lines(options.skip.iter().map(String::as_str))
            .map_err(|err| ResolutionError::InvalidPattern(err.to_string()))?;
        let prefer = PatternSet::parse_lines(options.prefer.iter().map(String::as_str))
            .map_err(|err| ResolutionError::InvalidPattern(err.to_string()))?;

        let mut by_name: HashMap<String, Vec<&PackageMeta>> = HashMap::new();
        let mut by_provide: HashMap<String, Vec<&PackageMeta>> = HashMap::new();
        let mut by_file: HashMap<String, Vec<&PackageMeta>> = HashMap::new();

        for package in candidates {
            by_name
                .entry(package.nevra.name.clone())
                .or_default()
                .push(package);
            by_provide
                .entry(package.nevra.name.clone())
                .or_default()
                .push(package);
            for provided in &package.provides {
                by_provide
                    .entry(provided.name.clone())
                    .or_default()
                    .push(package);
                if let Some(base) = provided.name.strip_suffix("()(64bit)") {
                    by_provide
                        .entry(base.to_string())
                        .or_default()
                        .push(package);
                }
            }
            for file in &package.files {
                by_file.entry(file.clone()).or_default().push(package);
            }
        }
        for list in by_provide.values_mut() {
            list.sort_by(|a, b| a.id.cmp(&b.id));
            list.dedup_by(|a, b| a.id == b.id);
        }

        let mut installed_by_name: HashMap<String, Vec<&InstalledPkg>> = HashMap::new();
        for package in installed {
            installed_by_name
                .entry(package.nevra.name.clone())
                .or_default()
                .push(package);
        }

        Ok(Self {
            installed,
            options,
            skip,
            prefer,
            by_name,
            by_provide,
            by_file,
            installed_by_name,
            selected: BTreeMap::new(),
            actions: HashMap::new(),
            already_installed: BTreeSet::new(),
            upgrade_names: HashSet::new(),
            obsolete_names: HashSet::new(),
            erased: BTreeMap::new(),
            erased_reasons: BTreeMap::new(),
        })
    }

    fn best_root(&self, name: &str, installed_arch: Option<&str>) -> Option<PackageMeta> {
        let candidates = self.by_name.get(name)?;
        self.best_candidate(candidates, installed_arch).cloned()
    }

    fn best_candidate(
        &self,
        candidates: &[&'a PackageMeta],
        installed_arch: Option<&str>,
    ) -> Option<&'a PackageMeta> {
        let mut best: Option<&PackageMeta> = None;
        for candidate in candidates {
            if !self.candidate_allowed(candidate, installed_arch) {
                continue;
            }
            if best
                .map(|current| self.candidate_better(candidate, current))
                .unwrap_or(true)
            {
                best = Some(candidate);
            }
        }
        best
    }

    fn candidate_allowed(&self, package: &PackageMeta, installed_arch: Option<&str>) -> bool {
        if self.skip_matches(package) {
            return false;
        }
        if let Some(media) = &self.options.media_filter {
            if &package.media != media {
                return false;
            }
        }
        if let Some(arch) = installed_arch {
            if !arch_ok(&package.nevra.arch, arch, self.options.strict_arch) {
                return false;
            }
        }
        true
    }

    fn candidate_better(&self, candidate: &PackageMeta, current: &PackageMeta) -> bool {
        let candidate_preferred = self.prefer_matches(candidate);
        let current_preferred = self.prefer_matches(current);
        if candidate_preferred != current_preferred {
            return candidate_preferred;
        }

        match compare_evr(&candidate.nevra.evr, &current.nevra.evr) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => {
                let candidate_rank = arch_rank(&candidate.nevra.arch);
                let current_rank = arch_rank(&current.nevra.arch);
                if candidate_rank != current_rank {
                    return candidate_rank > current_rank;
                }
                candidate.id < current.id
            }
        }
    }

    fn skip_matches(&self, package: &PackageMeta) -> bool {
        self.skip.matches(&package.nevra.name) || self.skip.matches(&package.nevra.to_string())
    }

    fn prefer_matches(&self, package: &PackageMeta) -> bool {
        self.prefer.matches(&package.nevra.name) || self.prefer.matches(&package.nevra.to_string())
    }

    fn process_package(
        &mut self,
        package: PackageMeta,
        action: TxAction,
        installed_arch: Option<&str>,
        mut chain: Vec<String>,
    ) -> Result<(), ResolutionError> {
        chain.push(package.nevra.to_string());
        let id = package.id.clone();
        self.actions.entry(id.clone()).or_insert(action);

        if self.selected.contains_key(&id) {
            return Ok(());
        }
        self.selected.insert(id.clone(), package.clone());

        if self.options.allow_nodeps {
            return Ok(());
        }

        self.mark_obsoletes(&package);

        let dependency_arch = if package.nevra.arch == "noarch" {
            installed_arch.map(str::to_string)
        } else {
            Some(package.nevra.arch.clone())
        };

        for dependency in &package.requires {
            if virtual_dependency(dependency) || self.selected_satisfies(dependency) {
                continue;
            }
            if let Some(installed_id) = self.installed_satisfies(dependency) {
                self.already_installed.insert(installed_id);
                continue;
            }

            let Some(provider) = self.find_provider(dependency, dependency_arch.as_deref()) else {
                return Err(ResolutionError::Unsatisfied {
                    package: package.nevra.to_string(),
                    dep: dependency.to_string(),
                    chain: chain.join(" -> "),
                });
            };
            if let Some(installed) = self.installed_counterpart(&provider) {
                self.already_installed.insert(installed);
                continue;
            }
            self.process_package(
                provider,
                TxAction::Install,
                dependency_arch.as_deref(),
                chain.clone(),
            )?;
        }

        for conflict in &package.conflicts {
            self.resolve_conflict(conflict, &id)?;
        }

        Ok(())
    }

    fn mark_obsoletes(&mut self, package: &PackageMeta) {
        for dependency in &package.obsoletes {
            for installed in self.installed {
                if installed.nevra.name == package.nevra.name {
                    continue;
                }
                if self.upgrade_names.contains(&installed.nevra.name)
                    || self.obsolete_names.contains(&installed.nevra.name)
                {
                    continue;
                }
                if installed_pkg_satisfies(installed, dependency) {
                    self.obsolete_names.insert(installed.nevra.name.clone());
                    self.already_installed.remove(&installed.id());
                    self.erased
                        .insert(installed.id(), meta_from_installed(installed));
                }
            }
        }
    }

    fn installed_counterpart(&self, candidate: &PackageMeta) -> Option<PkgId> {
        self.installed
            .iter()
            .find(|installed| {
                !self.removed_name(&installed.nevra.name)
                    && installed.nevra.name == candidate.nevra.name
                    && installed.nevra.arch == candidate.nevra.arch
                    && compare_evr(&installed.nevra.evr, &candidate.nevra.evr) == Ordering::Equal
            })
            .map(InstalledPkg::id)
    }

    fn removed_name(&self, name: &str) -> bool {
        self.upgrade_names.contains(name) || self.obsolete_names.contains(name)
    }

    fn find_provider(&self, dependency: &Dep, installed_arch: Option<&str>) -> Option<PackageMeta> {
        let candidates = if dependency.name.starts_with('/') {
            self.by_file.get(&dependency.name)
        } else {
            self.by_provide.get(&dependency.name)
        }?;

        let mut best: Option<&PackageMeta> = None;
        for candidate in candidates {
            if !self.candidate_allowed(candidate, installed_arch)
                || !package_satisfies(candidate, dependency)
            {
                continue;
            }
            if best
                .map(|current| self.candidate_better(candidate, current))
                .unwrap_or(true)
            {
                best = Some(candidate);
            }
        }
        best.cloned()
    }

    fn selected_satisfies(&self, dependency: &Dep) -> bool {
        self.selected
            .values()
            .any(|package| package_satisfies(package, dependency))
    }

    fn installed_satisfies(&self, dependency: &Dep) -> Option<PkgId> {
        self.installed
            .iter()
            .filter(|package| !self.removed_name(&package.nevra.name))
            .find(|package| installed_pkg_satisfies(package, dependency))
            .map(InstalledPkg::id)
    }

    fn resolve_conflict(
        &mut self,
        dependency: &Dep,
        current: &PkgId,
    ) -> Result<(), ResolutionError> {
        for (id, package) in &self.selected {
            if id != current && package_satisfies(package, dependency) {
                return Err(ResolutionError::Conflict {
                    package: current.to_string(),
                    other: package.nevra.to_string(),
                });
            }
        }

        let conflicting: Vec<InstalledPkg> = self
            .installed
            .iter()
            .filter(|package| {
                !self.removed_name(&package.nevra.name)
                    && installed_pkg_satisfies(package, dependency)
            })
            .cloned()
            .collect();

        if conflicting.is_empty() {
            return Ok(());
        }
        if !self.options.auto_update {
            return Err(ResolutionError::Conflict {
                package: current.to_string(),
                other: conflicting[0].nevra.to_string(),
            });
        }

        for package in conflicting {
            self.erase_installed(&package, "conflict with new package");
        }
        Ok(())
    }

    fn erase_installed(&mut self, package: &InstalledPkg, reason: &str) {
        self.obsolete_names.insert(package.nevra.name.clone());
        self.already_installed.remove(&package.id());
        self.erased
            .insert(package.id(), meta_from_installed(package));
        self.erased_reasons.insert(package.id(), reason.to_string());
    }

    /// Removes installed packages that lose a capability because of the
    /// planned transaction.
    ///
    /// This mirrors the reference resolver: only packages whose dependency
    /// was provided by an upgraded/obsoleted package are affected. A package
    /// that was already broken before the transaction is left alone, which
    /// avoids the mass removals caused by incomplete metadata.
    fn remove_broken_dependents(&mut self) {
        loop {
            let lost = self.lost_provides();
            if lost.is_empty() {
                break;
            }

            let installed: Vec<InstalledPkg> = self.installed.to_vec();
            let mut changed = false;
            'outer: for package in installed {
                if self.removed_name(&package.nevra.name)
                    || self.selected.contains_key(&package.id())
                {
                    continue;
                }
                for dependency in &package.requires {
                    if virtual_dependency(dependency) || !lost.contains(&dependency.name) {
                        continue;
                    }
                    if self.selected_satisfies(dependency)
                        || self.installed_satisfies(dependency).is_some()
                    {
                        continue;
                    }
                    let reason = removal_reason(dependency);
                    self.erase_installed(&package, &reason);
                    changed = true;
                    break 'outer;
                }
            }

            if !changed {
                break;
            }
        }
    }

    /// Capability names that were provided by an upgraded, obsoleted, or
    /// already erased installed package and are no longer available.
    fn lost_provides(&self) -> HashSet<String> {
        let mut lost = HashSet::new();
        for package in self.installed {
            if !self.removed_name(&package.nevra.name) {
                continue;
            }
            for provided in &package.provides {
                if !self.capability_available(&provided.name) {
                    lost.insert(provided.name.clone());
                }
            }
            if !self.capability_available(&package.nevra.name) {
                lost.insert(package.nevra.name.clone());
            }
        }
        lost
    }

    fn capability_available(&self, name: &str) -> bool {
        self.selected.values().any(|package| {
            package.nevra.name == name
                || package
                    .provides
                    .iter()
                    .any(|provided| provided.name == name)
        }) || self.installed.iter().any(|package| {
            !self.removed_name(&package.nevra.name)
                && (package.nevra.name == name
                    || package
                        .provides
                        .iter()
                        .any(|provided| provided.name == name))
        })
    }

    fn finish(&self) -> Result<TxPlan, ResolutionError> {
        let mut order = Vec::new();
        let mut visited = HashSet::new();
        let mut visiting = HashSet::new();
        for id in self.selected.keys() {
            self.visit(id, &mut order, &mut visited, &mut visiting);
        }

        let mut steps = Vec::with_capacity(order.len());
        for id in order {
            let Some(package) = self.selected.get(&id).cloned() else {
                continue;
            };
            let action = self.actions.get(&id).cloned().unwrap_or(TxAction::Install);
            steps.push(TxStep {
                action,
                package,
                reason: None,
                source: None,
            });
        }

        for (id, package) in &self.erased {
            steps.push(TxStep {
                action: TxAction::Erase,
                package: package.clone(),
                reason: self
                    .erased_reasons
                    .get(id)
                    .cloned()
                    .or_else(|| Some("obsoleted".to_string())),
                source: None,
            });
        }

        let total_download_size = steps
            .iter()
            .filter(|step| !matches!(&step.action, TxAction::Erase))
            .map(|step| step.package.size)
            .sum();

        Ok(TxPlan {
            steps,
            total_download_size,
            total_install_size: total_download_size,
            already_installed: self.already_installed.iter().cloned().collect(),
        })
    }

    fn visit(
        &self,
        id: &PkgId,
        order: &mut Vec<PkgId>,
        visited: &mut HashSet<PkgId>,
        visiting: &mut HashSet<PkgId>,
    ) {
        if visited.contains(id) || visiting.contains(id) {
            return;
        }
        visiting.insert(id.clone());

        if let Some(package) = self.selected.get(id) {
            for dependency in &package.requires {
                if let Some(provider) = self.selected_provider(dependency) {
                    self.visit(&provider, order, visited, visiting);
                }
            }
        }

        visiting.remove(id);
        visited.insert(id.clone());
        order.push(id.clone());
    }

    fn selected_provider(&self, dependency: &Dep) -> Option<PkgId> {
        self.selected
            .iter()
            .filter(|(_, package)| package_satisfies(package, dependency))
            .map(|(id, _)| id.clone())
            .min()
    }
}

fn capability_matches(provided: &str, needed: &str) -> bool {
    provided == needed
        || provided.strip_suffix("()(64bit)") == Some(needed)
        || needed.strip_suffix("()(64bit)") == Some(provided)
}

fn virtual_dependency(dependency: &Dep) -> bool {
    dependency.name.starts_with("rpmlib(") || dependency.name.starts_with("config(")
}

/// Builds the reference-compatible reason shown under a removed package.
fn removal_reason(dependency: &Dep) -> String {
    if let Some(raw) = dependency.raw.as_deref() {
        let mut parts = raw.split_whitespace();
        let name = parts.next().unwrap_or(dependency.name.as_str());
        if let (Some(_op), Some(version)) = (parts.next(), parts.next()) {
            // rpm's CLI prints `=` while the reference URPM text uses `==`.
            return format!(
                "due to unsatisfied {} {} {}",
                name,
                rpm_operator(dependency.op),
                version
            );
        }
        return format!("due to missing {name}");
    }
    match (&dependency.op, &dependency.evr) {
        (DepOp::Any, _) | (_, None) => format!("due to missing {}", dependency.name),
        (op, Some(evr)) => format!(
            "due to unsatisfied {} {} {}",
            dependency.name,
            rpm_operator(*op),
            evr
        ),
    }
}

fn rpm_operator(op: DepOp) -> &'static str {
    match op {
        DepOp::Any => "",
        DepOp::Eq => "==",
        DepOp::Lt => "<",
        DepOp::Le => "<=",
        DepOp::Gt => ">",
        DepOp::Ge => ">=",
    }
}

pub(crate) fn meta_from_installed(package: &InstalledPkg) -> PackageMeta {
    PackageMeta {
        id: package.id(),
        nevra: package.nevra.clone(),
        media: "installed".to_string(),
        size: package.size,
        group: None,
        disttag: package.disttag.clone(),
        distepoch: package.distepoch.clone(),
        summary: String::new(),
        description: String::new(),
        requires: Vec::new(),
        provides: package.provides.clone(),
        conflicts: Vec::new(),
        obsoletes: Vec::new(),
        files: package.files.clone(),
    }
}

fn package_satisfies(package: &PackageMeta, dependency: &Dep) -> bool {
    if (dependency.name.contains("()") || dependency.name.contains(".so"))
        && (capability_matches(&package.nevra.name, &dependency.name)
            || package
                .provides
                .iter()
                .any(|provided| capability_matches(&provided.name, &dependency.name)))
    {
        return true;
    }

    if dependency.name.starts_with('/') {
        return package.files.iter().any(|file| file == &dependency.name);
    }

    if dependency.name == package.nevra.name {
        return dep_version_matches(&package.nevra.evr, dependency);
    }

    package.provides.iter().any(|provided| {
        provided.name == dependency.name
            && match (&dependency.evr, &provided.evr) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(_), Some(actual)) => {
                    dep_evr_matches(actual, dependency.op, dependency.evr.as_ref())
                }
            }
    })
}

pub(crate) fn installed_pkg_satisfies(package: &InstalledPkg, dependency: &Dep) -> bool {
    if (dependency.name.contains("()") || dependency.name.contains(".so"))
        && (capability_matches(&package.nevra.name, &dependency.name)
            || package
                .provides
                .iter()
                .any(|provided| capability_matches(&provided.name, &dependency.name)))
    {
        return true;
    }

    if dependency.name.starts_with('/') {
        return package.files.iter().any(|file| file == &dependency.name);
    }

    if dependency.name == package.nevra.name {
        return dep_version_matches(&package.nevra.evr, dependency);
    }

    package.provides.iter().any(|provided| {
        provided.name == dependency.name
            && match (&dependency.evr, &provided.evr) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(_), Some(actual)) => {
                    dep_evr_matches(actual, dependency.op, dependency.evr.as_ref())
                }
            }
    })
}

fn dep_version_matches(actual: &Evr, dependency: &Dep) -> bool {
    match &dependency.evr {
        Some(wanted) => dep_evr_matches(actual, dependency.op, Some(wanted)),
        None => true,
    }
}

fn dep_evr_matches(actual: &Evr, op: DepOp, wanted: Option<&Evr>) -> bool {
    if op == DepOp::Any {
        return true;
    }
    let Some(wanted) = wanted else {
        return true;
    };
    if actual.version == wanted.version && actual.release == wanted.release {
        return matches!(op, DepOp::Eq | DepOp::Le | DepOp::Ge);
    }

    // A requirement without a release (`gzip = 1.15`) matches any release of
    // that version, as rpm does.
    let cmp = if wanted.release.is_empty() {
        compare_evr(
            &Evr::new(0, actual.version.clone(), String::new()),
            &Evr::new(0, wanted.version.clone(), String::new()),
        )
    } else {
        compare_evr(actual, wanted)
    };
    compare_matches(cmp, op)
}

fn compare_matches(cmp: Ordering, op: DepOp) -> bool {
    match op {
        DepOp::Any => true,
        DepOp::Eq => cmp == Ordering::Equal,
        DepOp::Lt => cmp == Ordering::Less,
        DepOp::Le => cmp != Ordering::Greater,
        DepOp::Gt => cmp == Ordering::Greater,
        DepOp::Ge => cmp != Ordering::Less,
    }
}

fn arch_ok(candidate: &str, installed: &str, strict: bool) -> bool {
    if candidate == installed || candidate == "noarch" {
        return true;
    }
    if strict {
        return false;
    }
    matches!(
        (installed, candidate),
        ("x86_64", "i686" | "i586") | ("i686", "i586") | ("aarch64", "armv7hl")
    )
}

fn arch_rank(arch: &str) -> u8 {
    match arch {
        "x86_64" | "aarch64" => 4,
        "noarch" => 3,
        "i686" => 2,
        "i586" | "armv7hl" => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urpm_api::{DepKind, Nevra};

    fn evr(version: &str) -> Evr {
        Evr::new(0, version, "1")
    }

    fn package(name: &str, version: &str, arch: &str) -> PackageMeta {
        let nevra = Nevra::new(name, evr(version), arch);
        PackageMeta {
            id: PkgId::from(nevra.clone()),
            nevra,
            media: "Core".to_string(),
            size: 100,
            group: None,
            disttag: None,
            distepoch: None,
            summary: String::new(),
            description: String::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            conflicts: Vec::new(),
            obsoletes: Vec::new(),
            files: Vec::new(),
        }
    }

    fn installed(name: &str, version: &str, arch: &str) -> InstalledPkg {
        InstalledPkg {
            nevra: Nevra::new(name, evr(version), arch),
            size: 100,
            install_time: 0,
            vendor: None,
            disttag: None,
            distepoch: None,
            requires: Vec::new(),
            provides: Vec::new(),
            files: Vec::new(),
        }
    }

    fn requires(name: &str, version: Option<&str>) -> Dep {
        Dep {
            name: name.to_string(),
            op: if version.is_some() {
                DepOp::Ge
            } else {
                DepOp::Any
            },
            evr: version.map(evr),
            kind: DepKind::Requires,
            raw: None,
        }
    }

    fn provides(name: &str, version: &str) -> Dep {
        Dep {
            name: name.to_string(),
            op: DepOp::Eq,
            evr: Some(evr(version)),
            kind: DepKind::Provides,
            raw: None,
        }
    }

    fn obsoletes(name: &str) -> Dep {
        Dep {
            name: name.to_string(),
            op: DepOp::Any,
            evr: None,
            kind: DepKind::Obsoletes,
            raw: None,
        }
    }

    fn options() -> ResolveOptions {
        ResolveOptions::default()
    }

    fn resolve_names(
        installed_pkgs: &[InstalledPkg],
        candidates: &[PackageMeta],
        names: &[&str],
        options: ResolveOptions,
    ) -> Result<TxPlan, ResolutionError> {
        let owned: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        resolve(&ResolveRequest {
            installed: installed_pkgs,
            candidates,
            names: &owned,
            options,
        })
    }

    #[test]
    fn auto_select_upgrades_to_newest() {
        let installed_pkgs = vec![installed("bash", "1.0", "x86_64")];
        let candidates = vec![
            package("bash", "1.5", "x86_64"),
            package("bash", "2.0", "x86_64"),
        ];
        let plan = auto_select(&AutoSelectRequest {
            installed: &installed_pkgs,
            candidates: &candidates,
            options: options(),
        })
        .unwrap();

        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].package.nevra.evr.version, "2.0");
        assert!(matches!(&plan.steps[0].action, TxAction::Upgrade { .. }));
        assert_eq!(plan.total_download_size, 100);
    }

    #[test]
    fn auto_select_removes_dependents_of_lost_capabilities() {
        let mut cbor_old = installed("lib64cbor0", "0.13.0", "x86_64");
        cbor_old
            .provides
            .push(Dep::provides("libcbor.so.0.13()(64bit)"));

        let mut fido = installed("lib64fido21", "1.16.0", "x86_64");
        fido.requires
            .push(Dep::requires("libcbor.so.0.13()(64bit)"));
        fido.provides.push(Dep::provides("libfido2.so.1()(64bit)"));

        let mut openssh = installed("openssh", "9.6p1-2", "x86_64");
        openssh
            .requires
            .push(Dep::requires("libfido2.so.1()(64bit)"));

        let mut clients = installed("openssh-clients", "9.6p1-2", "x86_64");
        clients.requires.push(Dep {
            name: "openssh".to_string(),
            op: DepOp::Eq,
            evr: Some(Evr::new(0, "9.6p1", "2")),
            kind: DepKind::Requires,
            raw: Some("openssh == 9.6p1-2:0".to_string()),
        });

        let mut git_core = installed("git-core", "2.49.1", "x86_64");
        git_core.requires.push(Dep::requires("openssh-clients"));

        let installed_pkgs = vec![cbor_old, fido, openssh, clients, git_core];

        let mut cbor_new = package("lib64cbor0", "0.15.0", "x86_64");
        cbor_new
            .provides
            .push(Dep::provides("libcbor.so.0.15()(64bit)"));

        let plan = auto_select(&AutoSelectRequest {
            installed: &installed_pkgs,
            candidates: &[cbor_new],
            options: options(),
        })
        .unwrap();

        let erased: Vec<(&str, &str)> = plan
            .steps
            .iter()
            .filter(|step| matches!(&step.action, TxAction::Erase))
            .map(|step| {
                (
                    step.package.nevra.name.as_str(),
                    step.reason.as_deref().unwrap_or(""),
                )
            })
            .collect();

        assert_eq!(
            erased,
            [
                ("git-core", "due to missing openssh-clients",),
                ("lib64fido21", "due to missing libcbor.so.0.13()(64bit)",),
                ("openssh", "due to missing libfido2.so.1()(64bit)",),
                ("openssh-clients", "due to unsatisfied openssh == 9.6p1-2:0",),
            ]
        );
    }

    #[test]
    fn installs_dependencies_before_dependents() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let candidates = vec![app, package("libfoo", "1.0", "x86_64")];

        let plan = resolve_names(&[], &candidates, &["app"], options()).unwrap();
        let names: Vec<&str> = plan
            .steps
            .iter()
            .map(|step| step.package.nevra.name.as_str())
            .collect();
        assert_eq!(names, ["libfoo", "app"]);
        assert!(plan
            .steps
            .iter()
            .all(|step| matches!(&step.action, TxAction::Install)));
    }

    #[test]
    fn records_already_installed_dependencies() {
        let installed_pkgs = vec![installed("libfoo", "1.0", "x86_64")];
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let candidates = vec![app];

        let plan = resolve_names(&installed_pkgs, &candidates, &["app"], options()).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].package.nevra.name, "app");
        assert_eq!(
            plan.already_installed,
            vec![PkgId::from(Nevra::new("libfoo", evr("1.0"), "x86_64"))]
        );
    }

    #[test]
    fn skip_regex_filters_upgrade() {
        let installed_pkgs = vec![installed("lib64sqlite3_0", "1.0", "x86_64")];
        let candidates = vec![package("lib64sqlite3_0", "2.0", "x86_64")];
        let mut opts = options();
        opts.skip.push("/^lib64sqlite3_0/".to_string());

        let plan = auto_select(&AutoSelectRequest {
            installed: &installed_pkgs,
            candidates: &candidates,
            options: opts,
        })
        .unwrap();
        assert!(plan.steps.is_empty());
    }

    #[test]
    fn missing_dependency_is_reported() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libmissing", None));
        let candidates = vec![app];

        let err = resolve_names(&[], &candidates, &["app"], options()).unwrap_err();
        assert!(err.to_string().contains("libmissing"));
    }

    #[test]
    fn conflict_with_installed_package_is_reported() {
        let installed_pkgs = vec![installed("libfoo", "1.0", "x86_64")];
        let mut app = package("app", "1.0", "x86_64");
        app.conflicts.push(requires("libfoo", None));
        let candidates = vec![app];

        let err = resolve_names(&installed_pkgs, &candidates, &["app"], options()).unwrap_err();
        assert!(matches!(err, ResolutionError::Conflict { .. }));
    }

    #[test]
    fn strict_arch_rejects_i686_upgrade() {
        let installed_pkgs = vec![installed("tool", "1.0", "x86_64")];
        let candidates = vec![package("tool", "2.0", "i686")];

        let mut opts = options();
        opts.strict_arch = true;
        let plan = auto_select(&AutoSelectRequest {
            installed: &installed_pkgs,
            candidates: &candidates,
            options: opts,
        })
        .unwrap();
        assert!(plan.steps.is_empty());

        let plan = auto_select(&AutoSelectRequest {
            installed: &installed_pkgs,
            candidates: &candidates,
            options: options(),
        })
        .unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].package.nevra.arch, "i686");
    }

    #[test]
    fn prefer_selects_provider() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libx", None));
        let mut foo = package("foo", "1.0", "x86_64");
        foo.provides.push(provides("libx", "1.0"));
        let mut bar = package("bar", "1.0", "x86_64");
        bar.provides.push(provides("libx", "1.0"));
        let candidates = vec![app, foo, bar];

        let mut opts = options();
        opts.prefer.push("/^bar$/".to_string());
        let plan = resolve_names(&[], &candidates, &["app"], opts).unwrap();
        let names: Vec<&str> = plan
            .steps
            .iter()
            .map(|step| step.package.nevra.name.as_str())
            .collect();
        assert_eq!(names, ["bar", "app"]);
    }

    #[test]
    fn versioned_dependency_selects_newer_provider() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", Some("2.0")));
        let candidates = vec![
            app,
            package("libfoo", "1.0", "x86_64"),
            package("libfoo", "2.0", "x86_64"),
        ];

        let plan = resolve_names(&[], &candidates, &["app"], options()).unwrap();
        let lib = plan
            .steps
            .iter()
            .find(|step| step.package.nevra.name == "libfoo")
            .unwrap();
        assert_eq!(lib.package.nevra.evr.version, "2.0");
    }

    #[test]
    fn downgrade_requires_explicit_option() {
        let installed_pkgs = vec![installed("app", "2.0", "x86_64")];
        let candidates = vec![package("app", "1.0", "x86_64")];

        let plan = resolve_names(&installed_pkgs, &candidates, &["app"], options()).unwrap();
        assert!(plan.steps.is_empty());

        let mut opts = options();
        opts.downgrade = true;
        let plan = resolve_names(&installed_pkgs, &candidates, &["app"], opts).unwrap();
        assert!(matches!(&plan.steps[0].action, TxAction::Downgrade { .. }));
    }

    #[test]
    fn unknown_package_is_reported() {
        let err = resolve_names(&[], &[], &["missing"], options()).unwrap_err();
        assert!(matches!(err, ResolutionError::NotFound(_)));
    }

    #[test]
    fn dependency_cycle_terminates() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let mut lib = package("libfoo", "1.0", "x86_64");
        lib.requires.push(requires("app", None));
        let candidates = vec![app, lib];

        let plan = resolve_names(&[], &candidates, &["app"], options()).unwrap();
        assert_eq!(plan.steps.len(), 2);
    }

    #[test]
    fn obsoleted_installed_package_is_erased() {
        let installed_pkgs = vec![installed("oldpkg", "1.0", "x86_64")];
        let mut newpkg = package("newpkg", "2.0", "x86_64");
        newpkg.obsoletes.push(obsoletes("oldpkg"));
        let candidates = vec![newpkg];

        let plan = resolve_names(&installed_pkgs, &candidates, &["newpkg"], options()).unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].package.nevra.name, "newpkg");
        assert_eq!(plan.steps[1].package.nevra.name, "oldpkg");
        assert!(matches!(&plan.steps[1].action, TxAction::Erase));
    }

    #[test]
    fn obsoleted_provider_does_not_satisfy_dependency() {
        let mut oldpkg = installed("oldpkg", "1.0", "x86_64");
        oldpkg.provides.push(provides("libfoo", "1.0"));
        let installed_pkgs = vec![oldpkg];

        let mut newpkg = package("newpkg", "2.0", "x86_64");
        newpkg.requires.push(requires("libfoo", None));
        newpkg.obsoletes.push(obsoletes("oldpkg"));
        let candidates = vec![newpkg];

        let err = resolve_names(&installed_pkgs, &candidates, &["newpkg"], options()).unwrap_err();
        assert!(err.to_string().contains("libfoo"));
    }

    #[test]
    fn remove_rejects_required_package() {
        let mut app = installed("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let packages = vec![app, installed("libfoo", "1.0", "x86_64")];

        let err = remove(
            &packages,
            &["libfoo".to_string()],
            &RemoveOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ResolutionError::RequiredBy { .. }));
    }

    #[test]
    fn version_only_requirement_matches_any_release() {
        let actual = Evr::new(0, "1.15", "1");
        let wanted = Evr::new(0, "1.15", "");
        assert!(dep_evr_matches(&actual, DepOp::Eq, Some(&wanted)));
        assert!(dep_evr_matches(&actual, DepOp::Ge, Some(&wanted)));
        assert!(!dep_evr_matches(&actual, DepOp::Lt, Some(&wanted)));
    }

    #[test]
    fn remove_cascade_removes_reverse_dependents() {
        let mut app = installed("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let mut mid = installed("mid", "1.0", "x86_64");
        mid.requires.push(requires("app", None));
        let packages = vec![app, mid, installed("libfoo", "1.0", "x86_64")];

        let plan = remove(
            &packages,
            &["libfoo".to_string()],
            &RemoveOptions {
                cascade: true,
                ..RemoveOptions::default()
            },
        )
        .unwrap();
        let names: Vec<&str> = plan
            .steps
            .iter()
            .map(|step| step.package.nevra.name.as_str())
            .collect();

        assert_eq!(names.len(), 3);
        assert!(names.contains(&"libfoo"));
        assert!(names.contains(&"app"));
        assert!(names.contains(&"mid"));
    }

    #[test]
    fn remove_allows_nodeps() {
        let mut app = installed("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let packages = vec![app, installed("libfoo", "1.0", "x86_64")];

        let plan = remove(
            &packages,
            &["libfoo".to_string()],
            &RemoveOptions {
                allow_nodeps: true,
                force: false,
                cascade: false,
                ..RemoveOptions::default()
            },
        )
        .unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert!(matches!(&plan.steps[0].action, TxAction::Erase));
    }

    #[test]
    fn remove_orders_dependents_first() {
        let mut app = installed("app", "1.0", "x86_64");
        app.requires.push(requires("libfoo", None));
        let packages = vec![app, installed("libfoo", "1.0", "x86_64")];

        let plan = remove(
            &packages,
            &["app".to_string(), "libfoo".to_string()],
            &RemoveOptions::default(),
        )
        .unwrap();
        let names: Vec<&str> = plan
            .steps
            .iter()
            .map(|step| step.package.nevra.name.as_str())
            .collect();
        assert_eq!(names, ["app", "libfoo"]);
    }

    #[test]
    fn remove_unknown_package_is_reported() {
        let err = remove(&[], &["missing".to_string()], &RemoveOptions::default()).unwrap_err();
        assert!(matches!(err, ResolutionError::NotFound(_)));
    }

    #[test]
    fn unsatisfied_error_contains_chain() {
        let mut app = package("app", "1.0", "x86_64");
        app.requires.push(requires("mid", None));
        let mut mid = package("mid", "1.0", "x86_64");
        mid.requires.push(requires("missing", None));
        let candidates = vec![app, mid];

        let err = resolve_names(&[], &candidates, &["app"], options()).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("app-1.0-1.x86_64 -> mid-1.0-1.x86_64"),
            "{message}"
        );
        assert!(message.contains("missing"), "{message}");
    }
}
