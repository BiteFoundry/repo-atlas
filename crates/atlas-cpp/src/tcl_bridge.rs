//! Tcl registrations, subcommand dispatch and outbound scripts from the C/C++ AST.

use serde::{Deserialize, Serialize};

mod reader;
mod resolve;
mod wrapper;

pub(crate) use reader::collect;
pub(crate) use resolve::resolve;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub registrations: Vec<RawReg>,
    pub subcommands: Vec<RawSubcmd>,
    pub swig_targets: Vec<RawSwig>,
    pub evals: Vec<RawEval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrappers: Vec<RawWrapper>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrapper_calls: Vec<RawWrapperCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_vars: Vec<RawAppVar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RawMessage>,
    /// configured registrations and references whose name is not a literal
    #[serde(default, skip_serializing_if = "is_zero")]
    pub non_literal_registrations: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.registrations.is_empty()
            && self.subcommands.is_empty()
            && self.swig_targets.is_empty()
            && self.evals.is_empty()
            && self.wrappers.is_empty()
            && self.wrapper_calls.is_empty()
            && self.app_vars.is_empty()
            && self.messages.is_empty()
            && self.non_literal_registrations == 0
    }

    pub(crate) fn shrink(&mut self) {
        self.registrations.shrink_to_fit();
        self.subcommands.shrink_to_fit();
        for subcommand in &mut self.subcommands {
            subcommand.target_usrs.shrink_to_fit();
        }
        self.swig_targets.shrink_to_fit();
        self.evals.shrink_to_fit();
        self.wrappers.shrink_to_fit();
        self.wrapper_calls.shrink_to_fit();
        for call in &mut self.wrapper_calls {
            call.literals.shrink_to_fit();
            call.handlers.shrink_to_fit();
        }
        self.app_vars.shrink_to_fit();
        self.messages.shrink_to_fit();
    }
}

/// A definition (`is_define`) or a read of an application variable (C8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawAppVar {
    pub name: String,
    pub caller_usr: String,
    pub check_handler_usr: Option<String>,
    pub is_define: bool,
    pub file: String,
    pub line: u32,
}

/// An emitted message, by its literal ID or the name of its enum constant (C8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawMessage {
    pub id: String,
    pub caller_usr: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RawWrapper {
    Direct {
        usr: String,
        name_param: usize,
        handler_param: usize,
    },
    Forward {
        usr: String,
        callee_usr: String,
        params: Vec<Option<usize>>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawWrapperCall {
    pub callee_usr: String,
    pub registrar_usr: String,
    pub literals: Vec<(usize, String)>,
    pub handlers: Vec<(usize, String)>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawReg {
    pub tcl_name: String,
    pub handler_usr: String,
    pub registrar_usr: Option<String>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSubcmd {
    pub handler_usr: String,
    pub subcmd_name: String,
    pub target_usrs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSwig {
    pub wrapper_usr: String,
    pub target_usr: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEval {
    pub caller_usr: String,
    pub is_file: bool,
    pub text: String,
    pub file: String,
    pub line: u32,
}

/// Bridge facts whose references use the same IDs as the assembled Atlas.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResolvedTclBridge {
    pub commands: Vec<TclCommand>,
    pub subcommands: Vec<TclSubcommand>,
    pub evals: Vec<TclEval>,
    pub app_vars: Vec<AppVarSurface>,
    pub messages: Vec<MessageSurface>,
    pub non_literal_registrations: usize,
}

impl ResolvedTclBridge {
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.subcommands.is_empty()
            && self.evals.is_empty()
            && self.app_vars.is_empty()
            && self.messages.is_empty()
            && self.non_literal_registrations == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct AppVarSurface {
    pub name: String,
    pub caller_id: String,
    pub check_handler_id: Option<String>,
    pub is_define: bool,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct MessageSurface {
    pub id: String,
    pub caller_id: String,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TclCommand {
    pub tcl_name: String,
    pub handler_id: String,
    pub swig_target_id: Option<String>,
    pub registrar_id: Option<String>,
    pub reg: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TclSubcommand {
    pub tcl_name: String,
    pub subcmd_name: String,
    pub target_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TclEval {
    pub caller_id: String,
    pub is_file: bool,
    pub text: String,
    pub loc: String,
}
