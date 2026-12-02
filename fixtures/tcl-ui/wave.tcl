namespace eval ::waveLib {
    proc ready {} { return 1 }
    proc mark {tag} { return $tag }
    proc mapped {tag} { return $tag }
    namespace export {re[a-e]dy} mark
    namespace ensemble create
    namespace ensemble create -command ::waveMap -map {selected {mapped fixed}}
}
set globalCb ::waveLib::ready
namespace eval ::wave {
    set ns [namespace current]
    namespace eval $ns "namespace import -force ::waveLib::re?dy; set importOrigin $ns"
    variable selected [list ::waveLib::mark namespace]
    proc clicked {} {}
    proc quit {} {}
    proc tick {} {}
    oo::class create Gadget {
        constructor {} { my helper }
        method helper {} {}
        method run {} { my helper }
        destructor { my helper }
    }
    proc exercise {} {
        global globalCb
        variable selected
        variable actions
        if {[::wave::ready]} {
            switch -glob -- active skip - act* {::waveLib mark flat}
        }
        switch -regexp -nocase -matchvar hit -indexvar at -- active {
            ^ACTIVE$ {::waveMap selected}
        }
        $globalCb
        eval $selected
        $actions(open)
        set cb(close) ::wave::quit
        $cb(close)
        set obj [Gadget new]
        $obj run
        $obj destroy
        .wave configure -text {} -command $globalCb
        .wave configure -command $actions(open)
        set hook [namespace code {clicked}]
        .m entryconfigure 0 -command $hook
        button .scoped -command [namespace code {clicked}]
        wm protocol . WM_DELETE_WINDOW {::wave::quit; ::wave::tick}
        after idle {::wave::tick; ::wave::quit}
    }
}
set ::wave::actions(open) ::wave::clicked
::wave::exercise
