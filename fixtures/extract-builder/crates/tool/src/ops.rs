//! What the subcommands do.
use clap_shim::ArgMatches;

/// Create the workspace.
pub fn init() -> Result<(), String> {
    Ok(())
}

/// Add a remote.
pub fn remote_add(m: &ArgMatches) -> Result<(), String> {
    println!("add {}", m.value(0).unwrap_or("origin"));
    Ok(())
}

/// Remove a remote.
pub fn remote_remove(m: &ArgMatches) -> Result<(), String> {
    println!("remove {}", m.value(0).unwrap_or("origin"));
    Ok(())
}

/// Print the status.
pub fn status(_: &ArgMatches, verbose: bool) -> Result<(), String> {
    println!("ok{}", if verbose { " (verbose)" } else { "" });
    Ok(())
}

/// List the items.
pub fn list(_: &ArgMatches) -> Result<(), String> {
    Ok(())
}

/// Run the migrations.
pub fn migrate(_: &ArgMatches) -> Result<(), String> {
    Ok(())
}

/// Drop and create the database.
pub fn reset() -> Result<(), String> {
    Ok(())
}

/// Take a snapshot.
pub fn snapshot_create(_: &ArgMatches) -> Result<(), String> {
    Ok(())
}

/// Restore a snapshot.
pub fn snapshot_restore(_: &ArgMatches) -> Result<(), String> {
    Ok(())
}

/// List the users.
pub fn user_list() -> Result<(), String> {
    Ok(())
}

/// Add a user.
pub fn user_add(m: &ArgMatches) -> Result<(), String> {
    println!("user {}", m.value(0).unwrap_or("?"));
    Ok(())
}
