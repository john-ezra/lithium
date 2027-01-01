(() => {
    const controls = [];
    for (const element of document.querySelectorAll('a[href],button,input,textarea,select,[role],[tabindex],[contenteditable=true]')) {
        const rect = element.getBoundingClientRect();
        const x = Math.floor((Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2);
        const y = Math.floor((Math.max(0, rect.top) + Math.min(innerHeight, rect.bottom)) / 2);
        if (!rect.width || !rect.height || !element.contains(document.elementFromPoint(x, y))) continue;
        const label = element.getAttribute('aria-label') || element.placeholder || element.innerText || element.title || '';
        controls.push({ role: element.getAttribute('role') || element.type || element.localName,
            name: label.trim().slice(0, 120), x, y, disabled: !!element.disabled });
        if (controls.length === 100) break;
    }
    return { page: location.origin + location.pathname, title: document.title.slice(0, 256),
        width: innerWidth, height: innerHeight, text: document.body?.innerText.slice(0, 6000), controls };
})()
