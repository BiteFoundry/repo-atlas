import { leaf } from "@/leaf";
import fallback from "./leaf.js";
import { invoke as native } from "@tauri-apps/api/core";

function Component() { return null; }
const route = () => { fallback(); return leaf("route"); };
const app = { get(_path: string, _handler: unknown) {} };
app.get("/api/users", route);
test("route", route);
addEventListener("click", route);
createRoot(document.body).render(<Component onClick={route} />);
setTimeout(route, 0);
fetch(`/api/users/${id}`);
axios.post("/api/users");
native("greet");
