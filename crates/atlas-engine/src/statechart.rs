//! A state chart against one snapshot (BUILD-GUIDE 4장): the actions no function implements, the
//! actions with no transition, the invariants nothing checks, and the implementing functions no
//! command reaches (kinship over the snapshot's call graph, the same one the map shows).

use crate::view::View;
use atlas_model::schema::Statechart;
use serde::Serialize;

/// An action whose functions are not all on some command's path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OffPath {
    pub action: String,
    /// functions in the snapshot that no command reaches
    pub functions: Vec<String>,
    /// functions not in the snapshot (a chart kept from older data)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// What `repo-atlas build` reports about the chart. Lists keep the chart's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartReport {
    pub name: String,
    pub states: usize,
    pub transitions: usize,
    pub actions: usize,
    pub invariants: usize,
    /// steps (actions) of the bug path, when there is one
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bug_steps: Option<usize>,
    /// actions without an implementing function
    pub unmapped: Vec<String>,
    /// actions that label no transition of the state graph
    pub unused: Vec<String>,
    /// invariants without a checking function or test
    pub unchecked: Vec<String>,
    /// actions with a function no command reaches
    pub off_path: Vec<OffPath>,
}

/// The chart's report against `view` (the snapshot the chart describes: the last one).
pub fn chart_report(view: &View<'_>, sc: &Statechart) -> ChartReport {
    let mut off_path = Vec::new();
    for a in &sc.actions {
        let (mut functions, mut missing) = (Vec::new(), Vec::new());
        for id in &a.functions {
            if !view.snapshot.functions.contains_key(id.as_str()) {
                missing.push(id.clone());
            } else if view.kinship(id).is_empty() {
                functions.push(id.clone());
            }
        }
        if !functions.is_empty() || !missing.is_empty() {
            off_path.push(OffPath {
                action: a.name.clone(),
                functions,
                missing,
            });
        }
    }
    let invariants = sc.invariants.as_deref().unwrap_or_default();
    ChartReport {
        name: sc.name.clone(),
        states: sc.states.len(),
        transitions: sc.transitions.len(),
        actions: sc.actions.len(),
        invariants: invariants.len(),
        bug_steps: sc.bug.as_ref().map(|b| b.actions.len()),
        unmapped: sc
            .actions
            .iter()
            .filter(|a| a.functions.is_empty())
            .map(|a| a.name.clone())
            .collect(),
        unused: sc
            .actions
            .iter()
            .filter(|a| !sc.transitions.iter().any(|t| t.action == a.name))
            .map(|a| a.name.clone())
            .collect(),
        unchecked: invariants
            .iter()
            .filter(|i| {
                i.functions.as_deref().unwrap_or_default().is_empty()
                    && i.tests.as_deref().unwrap_or_default().is_empty()
            })
            .map(|i| i.name.clone())
            .collect(),
        off_path,
    }
}
