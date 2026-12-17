globalThis.cua = (() => {
  const raw = (method, params = {}) => tools.cua({ method, params });
  const observed = new Map();

  function currentSnapshot(appHandle) {
    const current = observed.get(appHandle);
    if (current === undefined) throw new Error("Read getAccessibilityTree before using this surface");
    return current.snapshotId;
  }

  function coordinateParams(appHandle, windowId) {
    const current = observed.get(appHandle);
    return current !== undefined && (current.windowId === undefined || current.windowId === windowId)
      ? { snapshotId: current.snapshotId }
      : {};
  }

  function createSurface(target, capabilities, paramsFor, requireAccessibility, requireKeyboard) {
    const scopedCall = (method, params, options) => raw(method, { ...paramsFor(params), ...(options ?? {}) });
    const action = (method, params, options) => scopedCall(method, params, options);
    function systemInputOptions(method, useSystemInput) {
      if (useSystemInput !== undefined && !capabilities.systemInput) {
        throw new Error(`${method} useSystemInput: not accepted for these arguments`);
      }
      return { useSystemInput };
    }
    const elementParams = () => ({ snapshotId: currentSnapshot(target.appHandle) });
    return {
      surface: {
        async show() {
          return scopedCall("show", {});
        },
        async getAccessibilityTree(options) {
          requireAccessibility();
          observed.delete(target.appHandle);
          const state = await scopedCall("getState", {
            ...(options?.maxElements === undefined ? {} : { maxElements: options.maxElements }),
            ...(options?.maxDepth === undefined ? {} : { maxDepth: options.maxDepth }),
            ...(options?.includeMenus === undefined ? {} : { includeMenus: options.includeMenus }),
            ...(options?.details === undefined ? {} : { details: options.details }),
            ...(options?.showDiff === undefined ? {} : { showDiff: options.showDiff }),
          });
          if (state.appHandle !== target.appHandle || state.windowId !== (target.windowId ?? null)) {
            throw new Error("Native observation belongs to another application or window");
          }
          observed.set(target.appHandle, { snapshotId: state.snapshotId, windowId: target.windowId });
          return state.tree;
        },
        async listActions(elementId) {
          requireAccessibility();
          return scopedCall("listActions", { ...elementParams(), elementId });
        },
        async getActionSchema(action) {
          return raw("getActionSchema", { action });
        },
        async performAction(elementId, name, argument) {
          requireAccessibility();
          return action("performAction", {
            ...elementParams(),
            elementId,
            action: name,
            ...(argument === undefined ? {} : { argument }),
          });
        },
        async invoke(elementId) {
          requireAccessibility();
          return action("invoke", { ...elementParams(), elementId });
        },
        async setValue(elementId, value) {
          requireAccessibility();
          return action("setValue", { ...elementParams(), elementId, value });
        },
        async selectText(elementId, text, options) {
          requireAccessibility();
          return action("selectText", {
            ...elementParams(),
            elementId,
            text,
            ...(options?.prefix === undefined ? {} : { prefix: options.prefix }),
            ...(options?.suffix === undefined ? {} : { suffix: options.suffix }),
            ...(options?.selectionType === undefined ? {} : { selectionType: options.selectionType }),
          });
        },
        async typeText(text) {
          requireKeyboard();
          return action("typeText", { text });
        },
        async paste(text, options) {
          requireKeyboard();
          return action("paste", {
            text,
            ...(options?.format === undefined ? {} : { format: options.format }),
          });
        },
        async pressKey(key, modifiers = [], options) {
          requireKeyboard();
          return action("pressKey", {
            key,
            modifiers: [...modifiers],
          }, systemInputOptions("pressKey", options?.useSystemInput));
        },
        async sendKeyEvent(key, direction, options) {
          requireKeyboard();
          return action("sendKeyEvent", {
            key,
            direction,
          }, systemInputOptions("sendKeyEvent", options?.useSystemInput));
        },
      },
      call: scopedCall,
      action,
      elementParams,
      systemInputOptions,
    };
  }

  function createWindow(appHandle, windowId, capabilities) {
    const base = createSurface(
      { appHandle, windowId },
      capabilities,
      (params) => ({ ...params, appHandle, windowId }),
      () => {},
      () => {
        if (!capabilities.keyboard.includes("window")) {
          throw new Error("Window-scoped keyboard input is not supported on current platform.");
        }
      },
    );
    return {
      ...base.surface,
      windowId,
      async getScreenshot() {
        const value = await base.call("screenshot", {});
        if (value === null || typeof value !== "object" || Array.isArray(value)
          || typeof value.attachmentId !== "string" || typeof value.path !== "string"
          || typeof value.width !== "number" || typeof value.height !== "number") {
          throw new Error("The CUA program binding must return an Image for screenshots");
        }
        return value;
      },
      async mouseMove(targetPoint, options) {
        base.systemInputOptions("mouseMove", options?.useSystemInput);
        const relative = options?.relative === undefined ? {} : { relative: options.relative };
        if (typeof targetPoint === "string") {
          return base.call("mouseMove", {
            ...base.elementParams(),
            elementId: targetPoint,
            ...relative,
          }, options);
        }
        const [x, y] = targetPoint;
        return base.call("mouseMove", {
          ...coordinateParams(appHandle, windowId),
          x,
          y,
          ...relative,
        }, options);
      },
      async toggleMouse(mouseButton, direction, options) {
        return base.call("toggleMouse", {
          mouseButton,
          direction,
        }, base.systemInputOptions("toggleMouse", options?.useSystemInput));
      },
      async click(targetPoint, options) {
        const mouseButton = options?.mouseButton ?? "left";
        const clickCount = options?.clickCount ?? 1;
        if (mouseButton !== "left" && clickCount !== 1) throw new Error("Only left double-click is supported");
        const modifiers = options?.modifiers === undefined ? {} : { modifiers: [...options.modifiers] };
        const hold = options?.holdMs === undefined ? {} : { holdMs: options.holdMs };
        const relative = options?.relative === undefined ? {} : { relative: options.relative };
        if (typeof targetPoint === "string") {
          return base.action("click", {
            ...base.elementParams(),
            ...modifiers,
            ...hold,
            ...relative,
            elementId: targetPoint,
            ...(mouseButton === "left" ? {} : { mouseButton }),
            ...(clickCount === 1 ? {} : { clickCount }),
          }, base.systemInputOptions("click", options?.useSystemInput));
        }
        const [x, y] = targetPoint;
        return base.action("click", {
          ...coordinateParams(appHandle, windowId),
          x,
          y,
          mouseButton,
          clickCount,
          ...modifiers,
          ...hold,
          ...relative,
        }, base.systemInputOptions("click", options?.useSystemInput));
      },
      async scroll(options) {
        if (options.deltaLinesX === 0 && options.deltaLinesY === 0) {
          throw new Error("At least one scroll delta must be nonzero");
        }
        return base.action("scroll", {
          ...coordinateParams(appHandle, windowId),
          x: options.x,
          y: options.y,
          deltaLinesX: options.deltaLinesX,
          deltaLinesY: options.deltaLinesY,
          ...(options.relative === undefined ? {} : { relative: options.relative }),
        });
      },
      async drag(from, to, options) {
        return base.call("drag", {
          ...coordinateParams(appHandle, windowId),
          fromX: from[0],
          fromY: from[1],
          toX: to[0],
          toY: to[1],
          ...(options?.relative === undefined ? {} : { relative: options.relative }),
          ...(options?.mouseButton === undefined ? {} : { mouseButton: options.mouseButton }),
          ...(options?.modifiers === undefined ? {} : { modifiers: [...options.modifiers] }),
        }, base.systemInputOptions("drag", options?.useSystemInput));
      },
    };
  }

  function createApp(appHandle, capabilities) {
    const base = createSurface(
      { appHandle },
      capabilities,
      (params) => ({ ...params, appHandle }),
      () => {
        if (!capabilities.appLevelAccessibility) {
          throw new Error("Application-level accessibility is not supported on current platform; observe a window instead.");
        }
      },
      () => {
        if (!capabilities.keyboard.includes("app")) {
          throw new Error("App-scoped keyboard input is not supported on current platform.");
        }
      },
    );
    return {
      ...base.surface,
      appHandle,
      async launch() {
        return base.action("launchApp", {});
      },
      async activate() {
        return base.action("activate", {});
      },
      async getWindows() {
        return base.call("listWindows", {});
      },
      getWindow(windowId) {
        if (typeof windowId !== "string" || windowId.length === 0) {
          return Promise.reject(new Error("windowId: expected a non-empty string"));
        }
        return Promise.resolve(createWindow(appHandle, windowId, capabilities));
      },
    };
  }

  const api = {
    async getCapabilities() {
      return raw("getCapabilities", {});
    },
    async listApps() {
      const apps = await raw("listApps", {});
      return apps.map(({ id, name, bundleId, ...state }) => ({
        id: id ?? (bundleId || (state.isRunning && state.pid !== undefined ? String(state.pid) : name)),
        displayName: name,
        ...state,
      }));
    },
    async findApps(query) {
      return raw("findApps", { query });
    },
    async getState() {
      return { apps: await api.listApps(), browsers: [] };
    },
    async getApp(selector) {
      if (typeof selector !== "string" || selector.length === 0) {
        throw new Error("selector: expected a non-empty string");
      }
      const capabilities = await api.getCapabilities();
      const { appHandle } = await raw("getApp", { selector });
      return createApp(appHandle, capabilities);
    },
  };
  return api;
})();
