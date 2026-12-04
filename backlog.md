# XmlCraft Backlog

## Features

- add/improve XBRL support
- add support for German/European E-Rechnung formats (at least XRechnung and Zugferd, but add other popular ones, as well), also support opening/editing PDF files with embedded XML and make sure not to brake the PDF; we should even support (html?) templates for generating hybrid PDF/XML E-Rechnung format from pure XML E-Rechnung format
- add/improve SOAP support (with SOAP client 1.1 and 1.2 and a debugger)
- add/improve HTML5 support (with browser view)
- add/improve OpenAPI support (2.0, 3.0, 3.1, 3.2)
- add/improve XPath and XQuery support (all popular versions, add debugger and profiler for XPath/XQuery engine)
- add/improve XSLT support (with XSLT editor with autocomplete and a debugger and profiler for the XSLT engine)
- add JSON schema support and bring JSON support on-par with XML support
- add BSON support
- add YAML support
- bring BSON and YAML support on-par with XML support
- conversion between XML, JSON and YAML (just like XMLSpy has for XML and JSON)
- diff and 3 way diff for XML, JSON, and YAML (just like XMLSpy has for XML and JSON)
- grid editor for all supported formats (just like XMLSpy has)

## UI

- I like the dynamic top bar, which adapts its action buttons to the currently selected/open file in the editor window, keep it!
- I don't like that a lot of features are hidden in the menu's xml sub menu
- The outline window on the left is too big, has too much focus, is too long; it should occupy only half the height and display its contents more compact; also make it more useful!
- We should also provide separate windows for functional groups, especially when we implement more and more features from the backlog, e.g.:
  - a transformation window to switch between XML/JSON/YAML/... and format related stuff (maybe this is also a good place for the schema related actions, but I'm not sure, yet)
  - a HTTP and/or OpenAPI related window
  - a SOAP window (it's rather deprecated, so keep it separate, don't mix in other modern actions/topics), it might need soap security/auth features as well
  - a German E-Rechnung window that supports validation of and transformation between XML/PDF E-Rechnung formats, maybe even a PDF viewer
  - an XPath/XSLT window
  - ... (as you can see, I like grouping them for their business value / topic)
- keep using buttons on the very left side to show/hide these windows; let the user move them around within our application (docking them on the left, bottom or right; maybe also on the top? or is the top reserved for editor windows? might be a good idea not to give the user too many options or else it will end in chaos)
- always keep tracking PDFcraft to make sure we're up-to-date with their basic components / framework, so that the applications will look alike (more or less, this is not a hard rule)
