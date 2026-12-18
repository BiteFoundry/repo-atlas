//! Tcl registrations, subcommand dispatch and outbound scripts from the C/C++ AST.

use serde::{Deserialize, Serialize};

mod reader;
mod resolve;
mod wrapper;

pub(crate) use reader::collect;
pub(crate) use resolve::resolve;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Facts {
    pub registrations: Vec<RawReg>,
    pub subcommands: Vec<RawSubcmd>,
    pub swig_targets: Vec<RawSwig>,
    pub evals: Vec<RawEval>,
    #[serde(default)]
    pub wrappers: Vec<RawWrapper>,
    #[serde(default)]
    pub wrapper_calls: Vec<RawWrapperCall>,
    #[serde(default)]
    pub app_vars: Vec<RawAppVar>,
    #[serde(default)]
    pub messages: Vec<RawMessage>,
    /// configured registrations and references whose name is not a literal
    #[serde(default)]
    pub non_literal_registrations: usize,
}

fn serialize_opt_field<S: serde::ser::SerializeStruct, T: Serialize>(
    s: &mut S,
    name: &'static str,
    keep: bool,
    value: &T,
) -> Result<(), S::Error> {
    if keep {
        s.serialize_field(name, value)
    } else {
        s.skip_field(name)
    }
}

impl Facts {
    fn emit_required<S: serde::ser::SerializeStruct>(&self, s: &mut S) -> Result<(), S::Error> {
        s.serialize_field("registrations", &self.registrations)?;
        s.serialize_field("subcommands", &self.subcommands)?;
        s.serialize_field("swig_targets", &self.swig_targets)?;
        s.serialize_field("evals", &self.evals)
    }

    fn emit_optional<S: serde::ser::SerializeStruct>(
        &self,
        s: &mut S,
        keep: [bool; 5],
    ) -> Result<(), S::Error> {
        serialize_opt_field(s, "wrappers", keep[0], &self.wrappers)?;
        serialize_opt_field(s, "wrapper_calls", keep[1], &self.wrapper_calls)?;
        serialize_opt_field(s, "app_vars", keep[2], &self.app_vars)?;
        serialize_opt_field(s, "messages", keep[3], &self.messages)?;
        serialize_opt_field(
            s,
            "non_literal_registrations",
            keep[4],
            &self.non_literal_registrations,
        )
    }
}

impl Serialize for Facts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let human = serializer.is_human_readable();
        let keep = [
            !human || !self.wrappers.is_empty(),
            !human || !self.wrapper_calls.is_empty(),
            !human || !self.app_vars.is_empty(),
            !human || !self.messages.is_empty(),
            !human || self.non_literal_registrations != 0,
        ];
        let len = 4 + keep.iter().filter(|&&k| k).count();
        let mut s = serializer.serialize_struct("Facts", len)?;
        self.emit_required(&mut s)?;
        self.emit_optional(&mut s, keep)?;
        s.end()
    }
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
