## ADDED Requirements

### Requirement: Bounded numeric scanning lowers to WBC

The Wang source for the JSON wire scanner SHALL lower completely to WBC, retaining integer, fractional and exponent digit runs and existing relative byte offsets.

#### Scenario: Embedded scanner in an executable

- **WHEN** a VM executable imports the embedded jsonwire module and selects its bounded number scanner
- **THEN** the executable SHALL contain a lowerable Scanner.digits method and run without a native fallback

#### Scenario: Input ends inside a larger byte buffer

- **WHEN** a valid number spans the entire selected window and another digit follows outside the window
- **THEN** the scanner emits exactly the selected spelling with offsets relative to the window

#### Scenario: Adjacent array numbers

- **WHEN** integer, fractional and exponential numbers occur in a comma-separated array
- **THEN** the scanner preserves each spelling and leaves the separators to the enclosing parser

#### Scenario: Missing digits

- **WHEN** a fraction or signed exponent ends without its required digit or an integer has an illegal leading zero
- **THEN** the scanner returns invalid_number at the first invalid relative byte and publishes no partial tokens
