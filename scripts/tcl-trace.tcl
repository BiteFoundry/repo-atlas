#!/usr/bin/env tclsh
# Runtime call-pair tracer for Tcl scripts using `trace add execution`.
# Usage: tclsh scripts/tcl-trace.tcl <entry.tcl> [args...]
# Prints JSON array of sorted unique [caller, callee] pairs (leading `::` stripped) to stdout.

if {$argc < 1} {
    puts stderr "Usage: tclsh scripts/tcl-trace.tcl <entry.tcl> \[args...\]"
    exit 2
}

set ::__atlas_script [lindex $argv 0]
set ::argv [lrange $argv 1 end]
set ::argc [llength $::argv]
array set ::__atlas_pairs {}
set ::__atlas_traced {}

proc ::__atlas_norm {name} {
    string trimleft $name :
}

proc ::__atlas_on_enter {cmd op} {
    set callee [::__atlas_norm [lindex $cmd 0]]
    set lvl [expr {[info level] - 1}]
    set caller "<top>"
    while {$lvl >= 1} {
        set f [lindex [info level $lvl] 0]
        if {![string match ::__atlas_* $f] && ![string match __atlas_* $f]} {
            set caller [::__atlas_norm $f]
            break
        }
        incr lvl -1
    }
    if {$callee ne "" && ![string match __atlas_* $callee]} {
        set key "${caller}\u0000${callee}"
        set ::__atlas_pairs($key) 1
    }
}

proc ::__atlas_attach_ns {ns} {
    foreach p [info procs "${ns}::*"] {
        if {[string match ::__atlas_* $p]} continue
        if {[lsearch -exact $::__atlas_traced $p] < 0} {
            lappend ::__atlas_traced $p
            catch {trace add execution $p enter ::__atlas_on_enter}
        }
    }
    foreach child [namespace children $ns] {
        ::__atlas_attach_ns $child
    }
}

# Wrap `proc` so newly defined procs are automatically traced as scripts load.
rename ::proc ::__atlas_orig_proc
::__atlas_orig_proc ::proc {name arglist body} {
    set caller_ns [uplevel 1 {namespace current}]
    uplevel 1 [list ::__atlas_orig_proc $name $arglist $body]
    if {[string match ::* $name]} {
        set full $name
    } elseif {$caller_ns eq "::"} {
        set full "::$name"
    } else {
        set full "${caller_ns}::$name"
    }
    if {![string match ::__atlas_* $full]} {
        catch {trace add execution $full enter ::__atlas_on_enter}
    }
}

proc ::__atlas_json_escape {s} {
    string map [list "\\" "\\\\" "\"" "\\\"" "\n" "\\n" "\r" "\\r" "\t" "\\t"] $s
}

source $::__atlas_script
::__atlas_attach_ns ::

set items {}
foreach k [lsort [array names ::__atlas_pairs]] {
    lassign [split $k "\u0000"] from to
    lappend items [format {["%s","%s"]} [::__atlas_json_escape $from] [::__atlas_json_escape $to]]
}
puts "\[[join $items ,]\]"
