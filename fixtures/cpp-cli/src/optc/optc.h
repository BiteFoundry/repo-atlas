#pragma once

/* A tool picked with -t <name>: {"name", description, function}. */
struct optc_tool {
  const char *name;
  const char *desc;
  int (*run)(int argc, char **argv);
};

/* The tool named name, or NULL. */
const struct optc_tool *optc_find_tool(const char *name);
