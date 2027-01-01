(x, y) => {
    const element = x === undefined ? document.activeElement : document.elementFromPoint(x, y);
    if (!element || (x === undefined && element === document.body)) return null;
    const path = [];
    for (let node = element; node; node = node.parentElement) {
        if (node.id) {
            path.unshift('#' + CSS.escape(node.id));
            break;
        }
        let index = 1;
        for (let sibling = node.previousElementSibling; sibling; sibling = sibling.previousElementSibling) {
            if (sibling.localName === node.localName) index++;
        }
        path.unshift(node.localName + ':nth-of-type(' + index + ')');
    }
    const rect = element.getBoundingClientRect();
    const left = Math.max(0, Math.floor(rect.left) - 16);
    const top = Math.max(0, Math.floor(rect.top) - 16);
    const width = Math.min(innerWidth, Math.ceil(rect.right) + 16) - left;
    const height = Math.min(innerHeight, Math.ceil(rect.bottom) + 16) - top;
    if (width <= 0 || height <= 0) return null;
    const style = getComputedStyle(element);
    const description = [
        location.origin + location.pathname,
        path.join(' > ').slice(-1000),
        Math.round(rect.width) + ' × ' + Math.round(rect.height) + ' at ' + innerWidth + ' × ' + innerHeight,
        style.fontSize + ' ' + style.fontFamily + ', ' + style.color,
    ].join('\n');
    return { description, clip: { x: left + scrollX, y: top + scrollY, width, height, scale: 1 } };
}
