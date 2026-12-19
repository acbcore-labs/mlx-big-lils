#pragma once
struct Node { int val; Node* left; Node* right; };
inline bool is_leaf(const Node* n) {
    return n != nullptr && (n->left == nullptr || n->right == nullptr);
}
