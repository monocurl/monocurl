declare const __PACKAGE_VERSION__: string;

export const SERVER_NAME = "monocurl-mcp";
export const SERVER_TITLE = "Monocurl";
/** stamped from package.json at build time */
export const SERVER_VERSION: string =
  typeof __PACKAGE_VERSION__ === "string" ? __PACKAGE_VERSION__ : "0.0.0-dev";

export const SERVER_INSTRUCTIONS = [
  "Monocurl is a programming language and desktop app for mathematical animation. Scenes are .mcs files; libraries are .mcl files.",
  "Before writing Monocurl, read the docs resources (start with monocurl://docs/language-semantics, then the cheat sheet and the stdlib sources); the language is not Python or Manim.",
  "After every edit to a scene file, call check_scene to compile and run it and read its errors and print output, and render_frame to see a frame. Both use the running desktop app when there is one (the user then sees the same preview) and the headless monocurl binary otherwise.",
  "open_scene, preview_text and control_playback drive the desktop app and need it running; app_status says whether it is.",
  "Slides are numbered from 1; slide 0 is the code before the first slide.",
].join("\n");
