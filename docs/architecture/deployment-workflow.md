# Deployment Workflow

Official state machine for every Windows and Linux deployment job in Xivig PortableOS:

```mermaid
flowchart TD
    A["Select installation image"] --> B["Inspect image"]
    B --> C["Select destination disk"]
    C --> D["Inspect disk"]
    D --> E["Check compatibility"]
    E --> F["Generate deployment plan"]
    F --> G["Show destructive changes"]
    G --> H{"User approves exact plan?"}
    H -- No --> I["Cancel safely"]
    H -- Yes --> J["Revalidate disk identity"]
    J --> K["Execute deployment"]
    K --> L["Verify installation"]
    L --> M{"Verification successful?"}
    M -- Yes --> N["Completed"]
    M -- No --> O["Recovery required"]
```

## Key Design Notes
- No disk write may occur before node **J (`Revalidate disk identity`)** passes.
- Any failure, cancellation, or power loss during **K (`Execute deployment`)** transitions directly to **O (`Recovery required`)** with persisted SQLite checkpoints.
- During development and automated testing, nodes **D**, **J**, **K**, and **L** run against the simulated storage backend.
