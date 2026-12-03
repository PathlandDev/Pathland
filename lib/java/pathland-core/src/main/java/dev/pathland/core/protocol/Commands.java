package dev.pathland.core.protocol;

/** Commands per category (mirrors {@code pathland_core::tree/style/event/meta}). */
public final class Commands {

    /** TREE commands. */
    public static final class Tree {
        public static final int CREATE_NODE = 0x01;
        public static final int DELETE_NODE = 0x02;
        public static final int INSERT_CHILD = 0x03;
        public static final int REMOVE_CHILD = 0x04;
        public static final int MOVE_CHILD = 0x05;

        private Tree() {
        }
    }

    /** PARAMETER commands. */
    public static final class Parameter {
        public static final int SET_PROPERTY = 0x01;
        public static final int SET_DESIGN_TOKEN = 0x02;
        public static final int SET_TEXT = 0x03;
        public static final int SET_DATE = 0x04;
        public static final int SET_ATTRIBUTED_TEXT = 0x05;

        private Parameter() {
        }
    }

    /** EVENT commands (host to guest raw inputs). */
    public static final class Event {
        public static final int POINTER_DOWN = 0x01;
        public static final int POINTER_MOVE = 0x02;
        public static final int POINTER_UP = 0x03;
        public static final int KEY_DOWN = 0x04;
        public static final int KEY_UP = 0x05;
        public static final int VALUE_CHANGED = 0x06;
        public static final int TEXT_CHANGED = 0x07;
        public static final int FOCUS_CHANGED = 0x08;
        public static final int EDITING_CHANGED = 0x09;
        public static final int SUBMIT = 0x0A;
        public static final int SCROLL = 0x0B;
        public static final int WHEEL = 0x0C;
        public static final int DATE_CHANGED = 0x0D;
        /** Global navigation request (host to guest, never node-keyed). */
        public static final int NAVIGATE = 0x0E;
        public static final int MEDIA_PLAY_STATE_CHANGED = 0x0F;
        public static final int MEDIA_TIME_UPDATED = 0x10;
        public static final int MEDIA_ENDED = 0x11;
        public static final int MEDIA_VOLUME_CHANGED = 0x12;
        public static final int FIT_CHANGED = 0x13;
        public static final int MEDIA_DURATION_CHANGED = 0x14;
        public static final int VISIBLE_RANGE = 0x15;

        private Event() {
        }
    }

    /** META commands. */
    public static final class Meta {
        public static final int RESET = 0x01;
        public static final int ENVIRONMENT = 0x02;
        public static final int RESYNC = 0x03;
        public static final int PING = 0x04;
        public static final int PONG = 0x05;
        public static final int SET_COLOR_SCHEME = 0x06;
        public static final int RESET_THEME = 0x07;
        public static final int SET_WINDOW_METADATA = 0x08;
        public static final int SET_FOCUS = 0x09;
        public static final int SCROLL_TO_ITEM = 0x0A;

        private Meta() {
        }
    }

    /** {@code META::SET_WINDOW_METADATA} field ids. */
    public static final class WindowFields {
        public static final int TITLE = 0x0001;
        public static final int DESCRIPTION = 0x0002;
        public static final int LOCALE = 0x0003;

        private WindowFields() {
        }
    }

    /** {@code META::SET_COLOR_SCHEME} mode values. */
    public static final class ColorSchemeMode {
        public static final int PLATFORM = 0;
        public static final int LIGHT = 1;
        public static final int DARK = 2;

        private ColorSchemeMode() {
        }
    }

    /** {@code META::ENVIRONMENT} field ids. */
    public static final class Environment {
        public static final int VIEWPORT_WIDTH = 0x0001;
        public static final int VIEWPORT_HEIGHT = 0x0002;
        public static final int ROUTE = 0x0003;

        private Environment() {
        }
    }

    /** Flag bits shared across categories. */
    public static final class Flags {
        public static final int POINTER_SECONDARY = 0x0001;
        public static final int HOVER_ENTER = 0x0001;
        public static final int HOVER_LEAVE = 0x0002;
        public static final int KEY_REPEAT = 0x0002;
        public static final int NAVIGATE_URL = 0x0001;

        private Flags() {
        }
    }

    /** Canonical logical key codes carried by {@code EVENT::KEY_DOWN}/ {@code KEY_UP}. */
    public static final class Key {
        public static final int BACKSPACE = 0x08;
        public static final int TAB = 0x09;
        public static final int ENTER = 0x0D;
        public static final int ESCAPE = 0x1B;
        public static final int SPACE = 0x20;
        public static final int PAGE_UP = 0x21;
        public static final int PAGE_DOWN = 0x22;
        public static final int END = 0x23;
        public static final int HOME = 0x24;
        public static final int ARROW_LEFT = 0x25;
        public static final int ARROW_UP = 0x26;
        public static final int ARROW_RIGHT = 0x27;
        public static final int ARROW_DOWN = 0x28;
        public static final int DELETE = 0x2E;

        private Key() {
        }
    }

    /** Bits for the {@code EVENT_LISTENERS} semantic property. */
    public static final class Listeners {
        public static final int POINTER_DOWN = 1 << 0;
        public static final int POINTER_MOVE = 1 << 1;
        public static final int POINTER_UP = 1 << 2;
        public static final int KEY_DOWN = 1 << 3;
        public static final int KEY_UP = 1 << 4;
        public static final int FOCUS = 1 << 5;
        public static final int EDITING = 1 << 6;
        public static final int SUBMIT = 1 << 7;
        public static final int SCROLL = 1 << 8;
        public static final int WHEEL = 1 << 9;
        public static final int VISIBLE_RANGE = 1 << 10;
        public static final int POINTER = POINTER_DOWN | POINTER_MOVE | POINTER_UP;

        private Listeners() {
        }
    }

    /** Special size constants for WIDTH / HEIGHT. */
    public static final class Size {
        public static final float FILL = -1f;
        public static final float HUG_CONTENT = -2f;

        private Size() {
        }
    }

    private Commands() {
    }
}
