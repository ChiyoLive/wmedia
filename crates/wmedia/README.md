# wmedia

Feature-gated facade for wmedia components. Enable only the components your application uses.

The default build re-exports `wmedia_core` as `wmedia::core`. Optional features match the module names. `rayon` lets every enabled codec run on a thread pool of the application. Some modules are still placeholders.
